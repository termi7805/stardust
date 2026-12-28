use serde::{Deserialize, Serialize};

use crate::{
    EdgeSpec, Engine, Failure, FixLoop, Job, Node, NodeId, NodeKind, NodeStatus, PathText, Problem,
    Role, TransitionError, spec::MAX_FIXES,
};

const NAME: &str = "Security";
const ID: &str = "security";

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    #[default]
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    pub level: Level,
    pub blocks: bool,
    pub name: Option<String>,
    pub path: PathText,
    pub line: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    pub trouble: Option<Failure>,
    pub findings: Vec<Warning>,
    #[serde(default)]
    pub more: u32,
}

impl Level {
    pub fn word(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl Verdict {
    pub fn failed(trouble: Failure) -> Self {
        Self { trouble: Some(trouble), ..Self::default() }
    }

    pub fn count(&self) -> u32 {
        self.findings.len() as u32 + self.more
    }

    pub fn is_clean(&self) -> bool {
        self.trouble.is_none() && self.count() == 0
    }
}

impl NodeKind {
    pub fn is_security(&self) -> bool {
        matches!(self, Self::Security { .. })
    }

    pub fn fix(&self) -> Option<&FixLoop> {
        match self {
            Self::Command { fix, .. } => fix.as_ref(),
            Self::Security { fix, .. } => Some(fix),
            Self::Agent { .. } | Self::Gate => None,
        }
    }
}

impl Job {
    pub fn security(&self) -> Option<&Node> {
        self.nodes.iter().find(|node| node.spec.kind.is_security())
    }

    pub fn can_be_secured(&self) -> bool {
        self.final_gate().is_ok()
    }

    pub fn secure(&mut self, attempts: Option<u8>) -> Result<Vec<NodeId>, Problem> {
        let gate = self.final_gate()?;
        if attempts.is_some_and(|attempts| attempts > MAX_FIXES) {
            let node = NodeId::try_from(ID)?;
            return Err(crate::SpecError::TooManyFixes(node, MAX_FIXES).into());
        }
        let known = self.security().map(|node| (node.spec.id.clone(), node.status, node.attempt));
        match (known, attempts) {
            (None, None) => Ok(vec![]),
            (Some((id, NodeStatus::Running, _)), _) => {
                Err(TransitionError::DownstreamRunning(id).into())
            }
            (Some((id, ..)), Some(attempts)) => {
                if let NodeKind::Security { fix, .. } = &mut self.node_mut(&id)?.spec.kind {
                    fix.max_attempts = attempts;
                }
                Ok(vec![])
            }
            (Some((id, NodeStatus::Queued, 0)), None) => {
                self.spec.edges.retain(|edge| edge.from != id);
                self.spec.edges.iter_mut().filter(|e| e.to == id).for_each(|e| e.to = gate.clone());
                self.nodes.retain(|node| node.spec.id != id);
                Ok(vec![gate])
            }
            (Some((node, ..)), None) => Err(Problem::PhaseStarted { node }),
            (None, Some(attempts)) => self.insert_security(gate, attempts),
        }
    }

    fn final_gate(&self) -> Result<NodeId, Problem> {
        let mut last = self.nodes.iter().filter(|n| self.delivers_on_approve(&n.spec.id));
        let (Some(gate), None) = (last.next(), last.next()) else {
            return Err(Problem::NoFinalApproval);
        };
        match gate.status {
            NodeStatus::Verified => Err(TransitionError::AlreadyDelivered.into()),
            NodeStatus::Running => {
                Err(TransitionError::DownstreamRunning(gate.spec.id.clone()).into())
            }
            _ => Ok(gate.spec.id.clone()),
        }
    }

    fn insert_security(&mut self, gate: NodeId, attempts: u8) -> Result<Vec<NodeId>, Problem> {
        if self.nodes.len() >= crate::spec::MAX_NODES {
            return Err(crate::SpecError::NodeCount(self.nodes.len() + 1).into());
        }
        let taken = |id: &str| self.nodes.iter().any(|node| node.spec.id.as_str() == id);
        let names = std::iter::once(ID.to_owned()).chain((2..).map(|n| format!("{ID}-{n}")));
        let id = NodeId::try_from(names.into_iter().find(|id| !taken(id)).unwrap_or_default())?;
        let (check, engine) = self.repairs(&gate);
        let spec = crate::NodeSpec {
            id: id.clone(),
            name: NAME.into(),
            role: Role::Verifier,
            kind: NodeKind::Security { fix: FixLoop { max_attempts: attempts, engine }, check },
            needs_findings: None,
        };
        for edge in self.spec.edges.iter_mut().filter(|edge| edge.to == gate) {
            edge.to = id.clone();
        }
        self.spec.edges.push(EdgeSpec { from: id, to: gate.clone(), label: String::new() });
        let place = self.nodes.iter().position(|node| node.spec.id == gate).unwrap_or_default();
        self.nodes.insert(place, Node::new(spec));
        self.requeue(&gate)?;
        Ok(vec![gate])
    }

    fn repairs(&self, gate: &NodeId) -> (Option<String>, Engine) {
        let (mut check, mut engine, mut writer) = (None, None, None);
        let mut level = vec![gate.clone()];
        while !level.is_empty() && check.is_none() {
            let above: Vec<&Node> = level.iter().flat_map(|id| self.upstream(id)).collect();
            for node in &above {
                match &node.spec.kind {
                    NodeKind::Command { run, fix: Some(fix) } if check.is_none() => {
                        check = Some(run.clone());
                        engine = Some(fix.engine.clone());
                    }
                    NodeKind::Agent { engine, .. } if !node.spec.is_read_only() => {
                        writer.get_or_insert_with(|| engine.clone());
                    }
                    _ => {}
                }
            }
            let mut next: Vec<_> = above.iter().map(|node| node.spec.id.clone()).collect();
            next.sort_unstable();
            next.dedup();
            level = next;
        }
        (check, engine.or(writer).unwrap_or_default())
    }

    pub fn review(
        &mut self,
        id: &NodeId,
        attempt: u32,
        verdict: Verdict,
    ) -> Result<(), TransitionError> {
        self.running_mut(id, attempt)?.verdict = Some(verdict);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiffStat, Engines, JobId, JobSpec, JobStatus, Workflow, run::Outline};

    fn id(s: &str) -> NodeId {
        s.try_into().unwrap()
    }

    fn job() -> Job {
        let workflow = Workflow::standard("setup", "check", &Engines::recommended());
        Job::new(JobId(1), JobSpec { workflow, ..crate::test_spec() }, 0).unwrap()
    }

    fn pass(job: &mut Job, node: &str) {
        let attempt = job.start(&id(node), 1).unwrap();
        job.finish(&id(node), attempt, "abc".into(), DiffStat::default(), "ok".into(), 2).unwrap();
    }

    fn until_approval(job: &mut Job) {
        let before = |n: &&Node| n.status == NodeStatus::Queued;
        while let Some(next) =
            job.nodes.iter().filter(before).map(|n| n.spec.id.clone()).find(|id| job.is_ready(id))
        {
            pass(job, next.as_str());
        }
    }

    fn warning(blocks: bool) -> Warning {
        Warning {
            level: Level::High,
            blocks,
            name: Some("Key".into()),
            path: "src/a.rs".into(),
            line: Some(3),
            text: "A key".into(),
        }
    }

    #[test]
    fn it_goes_right_before_the_final_approval() {
        let mut job = job();
        let before = job.spec.edges.clone();
        assert_eq!(job.secure(Some(2)).unwrap(), [id("approval")]);
        let node = job.security().unwrap();
        let NodeKind::Security { fix, check } = &node.spec.kind else { panic!() };
        assert_eq!((fix.max_attempts, check.as_deref()), (2, Some("check")));
        assert_eq!(fix.engine, Engines::recommended().standard);
        for (step, above) in [("approval", "security"), ("security", "final-gate")] {
            let found: Vec<_> = job.upstream(&id(step)).map(|n| n.spec.id.clone()).collect();
            assert_eq!(found, [id(above)]);
        }
        assert_eq!(job.folder_of(&id("approval")), job.folder_of(&id("implement")));
        let sent = Outline::from(&job).job().unwrap();
        assert_eq!(sent, job);

        let many = crate::SpecError::TooManyFixes(id("security"), MAX_FIXES);
        assert_eq!(job.secure(Some(6)), Err(many.into()));
        job.secure(Some(4)).unwrap();
        assert_eq!(job.security().unwrap().spec.kind.fix().unwrap().max_attempts, 4);
        assert_eq!(job.nodes.iter().filter(|n| n.spec.kind.is_security()).count(), 1);
        assert_eq!(job.secure(None).unwrap(), [id("approval")]);
        assert_eq!((job.security(), &job.spec.edges), (None, &before));
    }

    #[test]
    fn an_approval_that_was_waiting_waits_for_the_review() {
        let mut job = job();
        until_approval(&mut job);
        assert_eq!(job.status(), JobStatus::Checkpoint);
        job.secure(Some(1)).unwrap();
        assert_eq!(job.node(&id("approval")).unwrap().commit, None);
        assert!(job.is_ready(&id("security")) && !job.is_ready(&id("approval")));
        let attempt = job.start(&id("security"), 3).unwrap();
        assert!(job.secure(Some(2)).is_err() && job.secure(None).is_err(), "está en marcha");
        job.fail(&id("security"), attempt, Problem::Interrupted.into(), 4).unwrap();
        assert_eq!(job.secure(None), Err(Problem::PhaseStarted { node: id("security") }));
        job.retry(&id("security")).unwrap();
        pass(&mut job, "security");
        pass(&mut job, "approval");
        job.approve(&id("approval"), 5).unwrap();
        assert!(job.secure(Some(1)).is_err(), "ya está entregado");
    }

    #[test]
    fn trouble_waits_for_the_person_and_warnings_do_not() {
        let mut job = job();
        job.secure(Some(1)).unwrap();
        for node in ["context", "preflight", "implement", "gate", "review", "fixes", "final-gate"] {
            pass(&mut job, node);
        }
        let security = id("security");
        let told = |job: &mut Job, verdict: Verdict| {
            let attempt = job.start(&security, 5).unwrap();
            job.review(&security, attempt, verdict).unwrap();
            let (commit, diff) = ("def".to_owned(), DiffStat::default());
            job.finish(&security, attempt, commit, diff, "ok".into(), 6).unwrap();
            assert_eq!(Outline::from(&*job).job().unwrap().security(), job.security());
        };
        let trouble = Some(Problem::NoStardome.into());
        let stuck = Verdict { trouble, findings: vec![warning(true)], more: 2 };
        told(&mut job, stuck.clone());
        assert_eq!(job.status(), JobStatus::Checkpoint);
        assert!(!job.is_ready(&id("approval")), "no sigue como si todo estuviera bien");
        assert!(job.security().unwrap().need().is_some());
        let mut repeated = job.clone();
        repeated.retry(&security).unwrap();
        assert_eq!(repeated.security().unwrap().verdict, None);
        told(&mut repeated, Verdict { trouble: None, findings: vec![warning(false)], more: 0 });
        assert!(repeated.is_ready(&id("approval")), "un aviso no para el job");

        job.approve(&security, 7).unwrap();
        assert!(job.is_ready(&id("approval")));
        assert_eq!(job.security().unwrap().verdict, Some(stuck), "lo pendiente no se olvida");
    }

    #[test]
    fn without_a_final_approval_there_is_nowhere_to_put_it() {
        let mut spec = crate::test_spec();
        spec.workflow.nodes.pop();
        spec.workflow.edges.pop();
        let mut job = Job::new(JobId(1), spec, 0).unwrap();
        assert_eq!(job.secure(Some(1)), Err(Problem::NoFinalApproval));
    }
}
