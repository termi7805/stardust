use stardust_core::{
    PermissionMode, Place, Project, ProjectDefaults, ProjectId, Scope, SecurityDefault,
};
use stardust_runtime::git::OWN;
use stardust_system::files;

use super::*;

const MAX_PROJECTS: usize = 200;
const MAX_NAME_CHARS: usize = 80;

pub(super) fn project_name(name: &str) -> Result<String> {
    let name = visible_line(name.trim());
    if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
        bail!(Problem::ProjectName { max: MAX_NAME_CHARS as u32 });
    }
    Ok(name)
}

impl<B: Backend> Engine<B> {
    pub(super) fn create_project(&self, respond: Responder, name: String, repo: PathBuf) {
        let name = match project_name(&name) {
            Ok(name) => name,
            Err(e) => return respond.send(Err(failure(e))),
        };
        let (backend, tx) = (self.backend.clone(), self.tx.clone());
        spawn_local(async move {
            let work = async move { Ok(open_repo(&*backend, &repo, None).await?.0) };
            let result = guard(limited(READ_LIMIT, Action::OpenRepository, work)).await;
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
        respond.send(created.map_err(failure));
    }

    pub(super) fn ensure_new_project(&self, repo: &Path) -> Result<()> {
        if let Some(same) = self.projects.values().find(|p| p.owns(repo)) {
            bail!(Problem::SameProject { name: same.name.clone() });
        }
        if self.projects.len() >= MAX_PROJECTS {
            bail!(Problem::TooManyProjects);
        }
        Ok(())
    }

    pub(super) fn update_project(
        &mut self,
        id: ProjectId,
        name: &str,
        defaults: ProjectDefaults,
    ) -> Result<()> {
        let mut project = self.project(id)?.clone();
        project.name = project_name(name)?;
        if !defaults.valid() {
            bail!(Problem::BadDefaults);
        }
        self.admits(defaults.permission_mode)?;
        project.defaults = defaults;
        let repo = project.repo.clone();
        self.store.update_project(&project)?;
        self.projects.insert(id, project.clone());
        self.broadcast(|| ServerMessage::Project { project });
        self.refresh_session_modes(Some(&repo));
        Ok(())
    }

    pub(super) fn set_security_default(&mut self, security: SecurityDefault) -> Result<()> {
        if !security.valid() {
            bail!(Problem::BadDefaults);
        }
        self.store.save_security(security)?;
        self.security = security;
        self.broadcast(|| ServerMessage::SecurityDefault { security });
        Ok(())
    }

    pub(super) fn security_of(&self, repo: &Path) -> SecurityDefault {
        let project = self.projects.values().find(|project| project.owns(repo));
        project.and_then(|project| project.defaults.security).unwrap_or(self.security)
    }

    pub(super) fn set_permission_default(&mut self, mode: PermissionMode) -> Result<()> {
        self.admits(Some(mode))?;
        self.store.save_permission_mode(mode)?;
        self.permission_mode = mode;
        self.broadcast(|| ServerMessage::PermissionDefault { mode });
        self.refresh_session_modes(None);
        Ok(())
    }

    pub(super) fn permission_mode_of(
        &self,
        session_override: Option<PermissionMode>,
        repo: &Path,
    ) -> PermissionMode {
        let project = self
            .projects
            .values()
            .find(|project| project.owns(repo))
            .and_then(|project| project.defaults.permission_mode);
        self.possible(PermissionMode::resolve(session_override, project, self.permission_mode))
    }

    pub(super) fn starting_mode(
        &self,
        chosen: Option<PermissionMode>,
        repo: &Path,
        tools: &[Tool],
    ) -> Option<PermissionMode> {
        let mut projects = self.projects.values().filter(|project| project.owns(repo));
        let inherits = chosen.is_none()
            && self.permission_mode.uses_sandbox()
            && projects.all(|project| project.defaults.permission_mode.is_none());
        let needs_account = |tool: &Tool| {
            let support = self.backend.mode_support(*tool);
            let mut reasons = support.iter().filter_map(|s| s.reason.as_ref());
            reasons.any(|reason| reason.sandbox_needs_account().is_some())
        };
        let falls = inherits && !tools.is_empty() && tools.iter().all(needs_account);
        if falls { Some(PermissionMode::Ask) } else { chosen }
    }

    fn possible(&self, mode: PermissionMode) -> PermissionMode {
        match mode.uses_sandbox() && !self.backend.isolates() {
            true => PermissionMode::Ask,
            false => mode,
        }
    }

    pub(super) fn admits(&self, chosen: Option<PermissionMode>) -> Result<()> {
        let sandbox = chosen.is_some_and(PermissionMode::uses_sandbox);
        if sandbox && !self.backend.isolates() {
            bail!(Problem::NoIsolation);
        }
        Ok(())
    }

    pub(super) fn leave_sandbox(&mut self, saved: Option<PermissionMode>) -> Result<()> {
        if self.backend.isolates() {
            return Ok(());
        }
        let sandbox = Some(PermissionMode::Sandbox);
        let ask = PermissionMode::Ask;
        if saved == sandbox {
            self.store.save_permission_mode(ask)?;
            self.left_sandbox(Subject::System, Scope::Default);
        }
        self.permission_mode = self.possible(self.permission_mode);
        let mut projects = vec![];
        for project in self.projects.values_mut() {
            if project.defaults.permission_mode == sandbox {
                project.defaults.permission_mode = Some(ask);
                self.store.update_project(project)?;
                projects.push(project.name.clone());
            }
        }
        for name in projects {
            self.left_sandbox(Subject::System, Scope::Project { name });
        }
        self.sessions_leave_sandbox();
        let jobs = self.records.iter().filter(|(_, record)| {
            let job = &record.job;
            job.spec.permission_mode == sandbox && job.status() != JobStatus::Completed
        });
        let jobs: Vec<_> = jobs.map(|(id, _)| *id).collect();
        for id in jobs {
            if let Some(record) = self.records.get_mut(&id) {
                record.job.spec.permission_mode = Some(ask);
            }
            self.left_sandbox(id, Scope::Workflow);
            self.touch(id);
        }
        Ok(())
    }

    pub(super) fn left_sandbox(&mut self, about: impl Into<Subject>, scope: Scope) {
        let notice = Notice::SandboxUnavailable { scope };
        eprintln!("stardustd: {}", stardust_texts::notice(&notice));
        self.event(about, EventKind::System, notice);
    }

    pub(super) fn check_mode(
        &self,
        tool: stardust_core::Backend,
        mode: PermissionMode,
    ) -> Result<()> {
        self.admits(Some(mode))?;
        let support = self.backend.mode_support(tool).into_iter().find(|s| s.mode == mode);
        if let Some(support) = support
            && !support.available
        {
            return Err(support
                .reason
                .unwrap_or_else(|| {
                    Problem::ModeUnsupported { tool, mode, reason: String::new() }.into()
                })
                .into());
        }
        Ok(())
    }

    pub(super) fn remove_project(&mut self, id: ProjectId) -> Result<()> {
        self.project(id)?;
        self.store.remove_project(id)?;
        self.projects.remove(&id);
        self.broadcast(|| ServerMessage::ProjectRemoved { project: id });
        Ok(())
    }

    pub(super) fn project(&self, id: ProjectId) -> Result<&Project> {
        self.projects.get(&id).because(Problem::UnknownProject { project: id })
    }

    pub(super) fn read_branches(&self, respond: Responder, place: Place) {
        let repo = match self.repo_of(place) {
            Ok(repo) => repo,
            Err(e) => return respond.send(Err(failure(e))),
        };
        let backend = self.backend.clone();
        spawn_local(async move {
            let work = async {
                let repo = files::real(&repo).because(Problem::CannotOpenRepository)?;
                let branches = backend.branches(&repo).await?;
                Ok(Reply::Branches { current: backend.current_branch(&repo).ok(), branches })
            };
            let reply = limited(READ_LIMIT, Action::ReadBranches, work).await;
            respond.send(reply.map_err(failure));
        });
    }

    pub(super) fn repo_of(&self, place: Place) -> Result<PathBuf> {
        Ok(match place {
            Place::Project { project } => self.project(project)?.repo.clone(),
            Place::Folder { repo } => repo,
            Place::Worktree { worktree } => {
                let found = self.worktrees.get(worktree);
                found.because(Problem::UnknownWorktree { worktree })?.repo.clone()
            }
        })
    }
}

pub(super) async fn open_repo<B: Backend>(
    backend: &B,
    repo: &Path,
    base: Option<String>,
) -> Result<(PathBuf, String, String)> {
    let repo = files::real(repo).because(Problem::CannotOpenRepository)?;
    let branch = match base {
        Some(base) if base.starts_with(OWN) => bail!(Problem::WorkBranch { branch: base }),
        Some(base) => base,
        None => backend.current_branch(&repo)?,
    };
    let head = backend.head(&Target { repo: repo.clone(), base: branch.clone() }).await?;
    Ok((repo, branch, head))
}
