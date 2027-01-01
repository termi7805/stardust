use stardust_core::{ModeSupport, PERMISSION_WAIT, PermissionDecision, PermissionMode, run::Ask};

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Permit {
    pub run: RunId,
    pub step: Id,
    pub need: Id,
    pub at: u64,
    pub tool: String,
    pub detail: String,
    pub allow_session: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    Run,
    Change,
    Read,
    Browse,
    Search,
    Prepare,
    Phase,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grant {
    SameCommand,
    AnyFile,
    TheseFiles,
    SameRequest,
    AgentDecides,
}

impl Permit {
    pub fn key(&self) -> (RunId, Id) {
        (self.run, self.need.clone())
    }

    pub fn wish(&self) -> Wish {
        match self.tool.as_str() {
            "Setup" => return Wish::Prepare,
            "Command" => return Wish::Phase,
            _ => {}
        }
        match self.tool.to_lowercase().as_str() {
            "bash" | "powershell" | "shell" | "execute" | "terminal" | "run_command" => Wish::Run,
            "edit" | "multiedit" | "notebookedit" | "write" | "patch" | "apply_patch" => {
                Wish::Change
            }
            "read" => Wish::Read,
            "webfetch" | "fetch" => Wish::Browse,
            "websearch" => Wish::Search,
            _ => Wish::Other,
        }
    }

    pub fn grant(&self, asker: Option<Backend>) -> Option<Grant> {
        if !self.allow_session {
            return None;
        }
        Some(match (asker?, self.wish()) {
            (Backend::Claude, Wish::Change) => Grant::AnyFile,
            (Backend::Codex, Wish::Change) => Grant::TheseFiles,
            (Backend::Claude | Backend::Codex, Wish::Run) => Grant::SameCommand,
            (Backend::Claude | Backend::Codex, _) => Grant::SameRequest,
            _ => Grant::AgentDecides,
        })
    }

    pub fn cut(&self) -> bool {
        let text = self.detail.trim_end();
        let counted = text.strip_suffix(']').and_then(|text| text.rsplit_once("… [+"));
        text.ends_with('…')
            || counted
                .is_some_and(|(_, n)| !n.is_empty() && n.bytes().all(|byte| byte.is_ascii_digit()))
    }

    pub fn left(&self, now: u64) -> u64 {
        let wait = PERMISSION_WAIT.as_millis() as u64;
        (self.at + wait).saturating_sub(now).min(wait) / 1000
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Held {
    pub mode: PermissionMode,
    pub own: bool,
}

#[derive(Default)]
pub(super) struct Permits {
    modes: HashMap<RunId, Held>,
    waiting: Vec<Permit>,
    sent: Vec<(RunId, Id)>,
}

fn wanted(run: &Run) -> Vec<Permit> {
    let found = run.needs().filter_map(|(step, need)| {
        let Ask::Permission { tool, detail, allow_session } = &need.ask else { return None };
        Some(Permit {
            run: run.id(),
            step: step.info.id.clone(),
            need: need.id.clone(),
            at: need.at,
            tool: clean(tool, NAME_CHARS),
            detail: reveal(detail),
            allow_session: *allow_session,
        })
    });
    found.collect()
}

impl Model {
    pub(super) fn read_permits(&mut self, run: &Run) -> bool {
        let id = run.id();
        if matches!(id, RunId::External(_)) {
            return false;
        }
        let held = Held { mode: run.mode(), own: run.own_mode() };
        let mut changed = self.permits.modes.insert(id, held) != Some(held);
        let new = if run.connected() { wanted(run) } else { vec![] };
        let old: Vec<_> = self.permits_of(id).cloned().collect();
        let asks = new.iter().any(|new| old.iter().all(|old| old.need != new.need));
        if new != old {
            changed = true;
            self.permits.waiting.retain(|permit| permit.run != id);
            self.permits.waiting.extend(new);
            self.permits.waiting.sort_by_key(|permit| permit.at);
            self.forget_sent();
        }
        if changed {
            self.changes |= Changes::SESSIONS | Changes::JOBS;
        }
        asks
    }

    pub(super) fn alert_permit(&mut self, run: &Run) {
        let target = match run.id() {
            RunId::Session(id) => Target::Session(id),
            RunId::Workflow(id) => Target::Job(id),
            RunId::External(_) => return,
        };
        self.alert(target, &clean(run.title(), NAME_CHARS), Reason::Permission);
    }

    fn forget_sent(&mut self) {
        let Permits { waiting, sent, .. } = &mut self.permits;
        sent.retain(|key| waiting.iter().any(|permit| permit.key() == *key));
    }

    pub(super) fn drop_permits(&mut self, gone: Option<RunId>) {
        let of = |run: RunId| gone.is_none_or(|gone| gone == run);
        self.permits.waiting.retain(|permit| !of(permit.run));
        if gone.is_some() {
            self.permits.modes.retain(|run, _| !of(*run));
        }
        self.forget_sent();
        self.changes |= Changes::SESSIONS | Changes::JOBS;
    }

    pub(super) fn clear_permits(&mut self) {
        self.permits = Permits::default();
    }

    pub fn permits(&self) -> &[Permit] {
        &self.permits.waiting
    }

    pub fn permits_of(&self, run: impl Into<RunId>) -> impl Iterator<Item = &Permit> {
        let run = run.into();
        self.permits.waiting.iter().filter(move |permit| permit.run == run)
    }

    pub fn wants_permit(&self, run: impl Into<RunId>) -> bool {
        self.permits_of(run).next().is_some()
    }

    pub fn permit_sent(&self, permit: &Permit) -> bool {
        self.permits.sent.contains(&permit.key())
    }

    pub fn asker(&self, permit: &Permit) -> Option<Backend> {
        if matches!(permit.wish(), Wish::Prepare | Wish::Phase) {
            return None;
        }
        match permit.run {
            RunId::Session(id) => Some(self.session(id)?.engine.backend),
            RunId::Workflow(id) => {
                let step = NodeId::try_from(String::from(permit.step.clone())).ok()?;
                match &self.job(id)?.node(&step).ok()?.spec.kind {
                    NodeKind::Agent { engine, .. } => Some(engine.backend),
                    kind => kind.fix().map(|fix| fix.engine.backend),
                }
            }
            RunId::External(_) => None,
        }
    }

    pub fn decide_permit(&mut self, permit: &Permit, decision: PermissionDecision) {
        let known = self.permits().contains(permit);
        let ends = decision == PermissionDecision::AllowSession && !permit.allow_session;
        if !known || ends || self.permit_sent(permit) || !self.online() {
            return;
        }
        let (step, need) = (permit.step.clone(), permit.need.clone());
        let command =
            Command::Order { run: permit.run, order: Order::Decide { step, need, decision } };
        match self.request(command, Pending::Permit(permit.key())) {
            Ok(()) => self.permits.sent.push(permit.key()),
            Err(e) => self.fail(e),
        }
        self.changes |= Changes::SESSIONS | Changes::JOBS;
    }

    pub(super) fn permit_answered(&mut self, key: (RunId, Id), result: Result<Reply, Live>) {
        if let Err(e) = result {
            self.permits.sent.retain(|sent| *sent != key);
            self.changes |= Changes::SESSIONS | Changes::JOBS;
            self.fail(live!(permit.not_sent, error = e));
        }
    }

    pub fn held(&self, run: impl Into<RunId>) -> Option<Held> {
        self.permits.modes.get(&run.into()).copied()
    }

    pub fn inherited(&self, project: Option<ProjectId>) -> (PermissionMode, bool) {
        let own = project.and_then(|id| self.project(id)?.defaults.permission_mode);
        (own.unwrap_or(self.default_mode), own.is_some())
    }

    pub fn starting(&self, project: Option<ProjectId>, backend: Backend) -> (PermissionMode, bool) {
        let (mode, from_project) = self.inherited(project);
        let falls = mode.uses_sandbox() && !from_project && self.sandbox_closed(backend);
        (if falls { PermissionMode::Ask } else { mode }, from_project)
    }

    pub fn sandbox_closed(&self, backend: Backend) -> bool {
        let mut reasons = self.support(backend).iter().filter_map(|s| s.reason.as_ref());
        reasons.any(|reason| reason.sandbox_closed())
    }

    pub fn shares_session(&self, backend: Backend) -> bool {
        let known = self.backends.iter().flatten().find(|known| known.backend == backend);
        known.is_some_and(|known| known.shared_session)
    }

    pub fn project_of_run(&self, run: RunId) -> Option<ProjectId> {
        match run {
            RunId::Session(id) => self.project_of(&self.worktree(self.session(id)?.worktree)?.repo),
            RunId::Workflow(id) => self.project_of(&self.job(id)?.spec.repo),
            RunId::External(_) => None,
        }
    }

    pub fn support(&self, backend: Backend) -> &[ModeSupport] {
        let known = self.backends.iter().flatten().find(|known| known.backend == backend);
        known.map_or(&[], |known| &known.modes)
    }

    pub fn has_sandbox(&self) -> bool {
        let mut known = Backend::ALL.iter().flat_map(|backend| self.support(*backend)).peekable();
        if known.peek().is_none() {
            return !cfg!(all(windows, not(test)));
        }
        !known.any(|support| support.reason.as_ref().is_some_and(no_sandbox))
    }

    pub fn refusal(&self, backend: Backend, mode: PermissionMode) -> Option<Failure> {
        if mode.uses_sandbox() && !self.has_sandbox() {
            return Some(Problem::NoIsolation.into());
        }
        let support = self.support(backend).iter().find(|support| support.mode == mode)?;
        (!support.available).then(|| {
            let reason = String::new();
            let unknown = Problem::ModeUnsupported { tool: backend, mode, reason };
            support.reason.clone().unwrap_or_else(|| unknown.into())
        })
    }

    pub fn run_refuses(&self, run: RunId, mode: PermissionMode) -> Option<Failure> {
        let backends = match run {
            RunId::Session(id) => {
                self.session(id).map(|session| session.engine.backend).into_iter().collect()
            }
            RunId::Workflow(id) => {
                let nodes = self.job(id).map_or(&[][..], |job| &job.nodes);
                let used = nodes.iter().filter_map(|node| match &node.spec.kind {
                    NodeKind::Agent { engine, .. } => Some(engine.backend),
                    kind => kind.fix().map(|fix| fix.engine.backend),
                });
                used.collect::<Vec<_>>()
            }
            RunId::External(_) => vec![],
        };
        let missing = mode.uses_sandbox() && !self.has_sandbox();
        let missing = missing.then(|| Problem::NoIsolation.into());
        missing.or_else(|| backends.into_iter().find_map(|backend| self.refusal(backend, mode)))
    }

    pub fn is_busy(&self, run: RunId) -> bool {
        match run {
            RunId::Session(id) => self.session(id).is_none_or(|s| !s.status.waiting()),
            RunId::Workflow(id) => self.job(id).is_none_or(runs),
            RunId::External(_) => true,
        }
    }

    pub fn set_mode(&mut self, run: RunId, mode: Option<PermissionMode>) {
        if !self.is_busy(run)
            && let Err(e) = self.request(Command::SetMode { run, mode }, Pending::Quiet)
        {
            self.fail(e);
        }
    }

    pub fn set_default_mode(&mut self, mode: PermissionMode) {
        self.action(Command::SetPermissionDefault { mode }, live!(modes.default_saved));
    }
}

pub fn no_sandbox(failure: &Failure) -> bool {
    failure.has(|problem| matches!(problem, Problem::NoIsolation))
}

#[cfg(test)]
mod tests {
    use stardust_core::{
        protocol::BackendInfo,
        run::{Need, Report},
    };

    use super::{super::tests::*, *};

    const ID: SessionId = SessionId(3);

    fn asking(tool: &str, detail: &str, ids: &[&str]) -> Run {
        let mut run = working().run();
        let can = Abilities { say: true, decide: true, ..Abilities::default() };
        run.apply(Report::Connected { can }).unwrap();
        for (at, id) in ids.iter().enumerate() {
            let (tool, detail) = (tool.into(), detail.into());
            let ask = Ask::Permission { tool, detail, allow_session: true };
            let need =
                Need { id: (*id).try_into().unwrap(), at: 10 + at as u64, ask, settled: false };
            run.apply(Report::Need { step: Id::chat(), attempt: 1, need }).unwrap();
        }
        run
    }

    fn working() -> Session {
        Session { status: SessionStatus::Working, ..session() }
    }

    fn told(model: &mut Model, run: Run) {
        model.receive(Incoming::Message(ServerMessage::Run(run.into())));
    }

    #[test]
    fn without_a_sandbox_nothing_offers_it() {
        let (mut model, _rx) = model(at_gate("a"));
        assert!(model.has_sandbox());
        let modes = |missing: Problem| {
            let sandbox = ModeSupport::unsupported(PermissionMode::Sandbox, missing);
            let backend = |backend| BackendInfo {
                backend,
                problem: None,
                session_problem: None,
                modes: vec![sandbox.clone(), ModeSupport::supported(PermissionMode::Ask)],
                shared_session: false,
            };
            Some(vec![backend(Backend::Claude)])
        };
        model.backends = modes(Problem::SandboxFailed);
        assert!(model.has_sandbox(), "está, aunque falle");
        model.backends = modes(Problem::NoIsolation);
        assert!(!model.has_sandbox());
        for backend in Backend::ALL {
            let why = model.refusal(backend, PermissionMode::Sandbox).unwrap();
            assert!(no_sandbox(&why));
            assert!(model.refusal(backend, PermissionMode::Ask).is_none());
        }
        let job = RunId::Workflow(model.jobs[0].id);
        assert!(model.run_refuses(job, PermissionMode::Sandbox).is_some());
    }

    #[test]
    fn claude_starts_asking_with_the_session_of_the_computer() {
        let (mut model, _rx) = model(at_gate("a"));
        let sandbox = PermissionMode::Sandbox;
        let needs = Problem::SandboxNeedsAccount { tool: Backend::Claude };
        let info = |backend, sandbox| BackendInfo {
            backend,
            problem: None,
            session_problem: None,
            modes: vec![sandbox, ModeSupport::supported(PermissionMode::Ask)],
            shared_session: backend == Backend::Claude,
        };
        model.backends = Some(vec![
            info(Backend::Claude, ModeSupport::unsupported(sandbox, needs)),
            info(Backend::Codex, ModeSupport::supported(sandbox)),
        ]);
        assert!(model.has_sandbox() && model.shares_session(Backend::Claude));
        assert!(model.refusal(Backend::Claude, sandbox).is_some());
        assert_eq!(model.starting(None, Backend::Claude), (PermissionMode::Ask, false));
        assert_eq!(model.starting(None, Backend::Codex), (sandbox, false));
        model.default_mode = PermissionMode::Automatic;
        assert_eq!(model.starting(None, Backend::Claude), (PermissionMode::Automatic, false));
        model.default_mode = sandbox;
        let not_yet = Problem::SandboxNotYet { tool: Backend::Opencode };
        model.backends =
            Some(vec![info(Backend::Opencode, ModeSupport::unsupported(sandbox, not_yet))]);
        assert!(model.has_sandbox());
        assert_eq!(model.starting(None, Backend::Opencode), (PermissionMode::Ask, false));
    }

    #[test]
    fn a_request_is_shown_whole_and_answered_once() {
        let (mut model, rx) = model(at_gate("a"));
        let detail = "uno\ndos\n\ttres";
        told(&mut model, asking("Bash", detail, &["p1", "p2"]));
        assert_eq!(model.permits().len(), 2);
        assert!(model.pending() >= 2 && model.wants_permit(ID));
        assert_eq!(model.alerts.iter().filter(|a| a.reason == Reason::Permission).count(), 1);
        let permit = model.permits()[0].clone();
        assert_eq!(permit.detail.lines().count(), 3);
        assert!(permit.detail.contains("tres") && !permit.cut());
        sent(&rx);
        model.decide_permit(&permit, PermissionDecision::Deny);
        model.decide_permit(&permit, PermissionDecision::AllowOnce);
        let [request] = &sent(&rx)[..] else { panic!("una sola respuesta") };
        let Command::Order { run, order: Order::Decide { step, need, decision } } =
            &request.command
        else {
            panic!("{request:?}")
        };
        assert_eq!((*run, step, need.as_str()), (ID.into(), &Id::chat(), "p1"));
        assert_eq!(*decision, PermissionDecision::Deny);
        reply(&mut model, request.id, Err(Failure::other("no")));
        assert!(!model.permit_sent(&permit), "se puede volver a contestar");
        told(&mut model, asking("Bash", detail, &["p2"]));
        assert_eq!(model.permits().len(), 1);
        model.decide_permit(&permit, PermissionDecision::AllowOnce);
        assert!(sent(&rx).is_empty(), "ya no espera");
    }

    #[test]
    fn a_lost_connection_leaves_nothing_to_allow() {
        let (mut model, rx) = model(at_gate("a"));
        told(&mut model, asking("Bash", "ls", &["p1"]));
        let permit = model.permits()[0].clone();
        model.receive(Incoming::Status(Status::Connecting));
        assert!(model.permits().is_empty());
        sent(&rx);
        model.decide_permit(&permit, PermissionDecision::AllowOnce);
        assert!(sent(&rx).is_empty());
    }

    #[test]
    fn what_a_session_allows_is_never_said_smaller_than_it_is() {
        let permit = |tool: &str, allow_session| Permit {
            run: ID.into(),
            step: Id::chat(),
            need: "p".try_into().unwrap(),
            at: 0,
            tool: tool.into(),
            detail: String::new(),
            allow_session,
        };
        let grant = |tool, backend| permit(tool, true).grant(Some(backend));
        assert_eq!(grant("Bash", Backend::Claude), Some(Grant::SameCommand));
        assert_eq!(grant("Edit", Backend::Claude), Some(Grant::AnyFile));
        assert_eq!(grant("mcp__x__y", Backend::Claude), Some(Grant::SameRequest));
        assert_eq!(grant("Edit", Backend::Codex), Some(Grant::TheseFiles));
        assert_eq!(grant("bash", Backend::Opencode), Some(Grant::AgentDecides));
        assert_eq!(grant("edit", Backend::Antigravity), Some(Grant::AgentDecides));
        assert_eq!(permit("Bash", false).grant(Some(Backend::Claude)), None);
        assert_eq!(permit("Setup", true).grant(None), None);
    }

    #[test]
    fn a_cut_text_is_told_apart_and_the_wait_runs_out() {
        let permit = |detail: &str| Permit {
            run: ID.into(),
            step: Id::chat(),
            need: "p".try_into().unwrap(),
            at: 1000,
            tool: "Bash".into(),
            detail: detail.into(),
            allow_session: false,
        };
        assert!(permit("largo… [+320]").cut() && permit("largo…").cut());
        assert!(!permit("a[1]").cut() && !permit("echo … [+x]").cut() && !permit("ls").cut());
        assert_eq!((permit("").left(1000), permit("").left(271_000)), (300, 30));
        assert_eq!((permit("").left(0), permit("").left(900_000)), (300, 0));
    }

    #[test]
    fn the_mode_of_a_session_follows_the_daemon_and_waits_for_the_agent() {
        let (mut model, rx) = model(at_gate("a"));
        let mut run = session().run();
        let mode = PermissionMode::Ask;
        run.apply(Report::Mode { mode, own: true }).unwrap();
        told(&mut model, run);
        assert_eq!(model.held(ID), Some(Held { mode, own: true }));
        sent(&rx);
        model.set_mode(ID.into(), None);
        let [request] = &sent(&rx)[..] else { panic!("una orden") };
        assert!(matches!(request.command, Command::SetMode { mode: None, .. }));
        told(&mut model, working().run());
        sent(&rx);
        model.set_mode(ID.into(), Some(PermissionMode::FullAccess));
        assert!(sent(&rx).is_empty());
        model.receive(Incoming::Message(ServerMessage::PermissionDefault { mode }));
        assert_eq!(model.inherited(None), (mode, false));
    }
}
