use std::{
    fmt,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::run::{Abilities, Change, Content, Id, Order, Rejected, Report, Run, Write};

pub const VERSION: u32 = 1;
pub const MAX_LINE_BYTES: usize = 256 * 1024;

pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("stardust").join("external.sock")
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entrance {
    Open {
        version: u32,
        program: String,
        title: String,
        #[serde(default)]
        can: Abilities,
    },
    Resume {
        version: u32,
        run: u32,
        key: String,
        #[serde(default)]
        can: Option<Abilities>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Told {
    Hello { version: u32 },
    Opened { run: u32, key: String },
    Resumed { run: u32, steps: Vec<Known> },
    Refused { reason: Denied },
    Rejected { line: u64, reason: Rejected },
    Saved { line: u64 },
    Order { order: Order },
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Known {
    pub step: Id,
    pub attempt: u32,
    pub next: u64,
    pub started: bool,
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Denied {
    Version { expected: u32 },
    BadMessage,
    BadText,
    BadKey,
    Busy,
    Closed,
    TooLate,
    TooLong { max: u32 },
    TooMany { max: u32 },
    TooFast,
    NotSaved,
    Closing,
}

impl Denied {
    pub fn passes(&self) -> bool {
        matches!(self, Self::Busy | Self::Closing | Self::NotSaved | Self::TooFast)
    }
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl std::error::Error for Denied {}

pub fn admitted(mut report: Report, now: u64) -> Result<Report, Rejected> {
    let fix = |at: &mut u64| {
        if *at == 0 || *at > now {
            *at = now;
        }
    };
    match &mut report {
        Report::Project { .. }
        | Report::Archived { .. }
        | Report::Mode { .. }
        | Report::Connected { .. }
        | Report::Disconnected
        | Report::Changes { .. } => return Err(Rejected::NotAllowed),
        Report::Started { at, .. } | Report::Ended { at, .. } | Report::Closed { at } => fix(at),
        Report::Need { need, .. } => fix(&mut need.at),
        Report::Write { write, .. } => match write {
            Write::TurnStarted { at, .. }
            | Write::TurnEnded { at, .. }
            | Write::Finished { at, .. } => fix(at),
            Write::Entry { change: Change::Add { content: Content::Tool(call) }, .. } => {
                fix(call.started_at.get_or_insert(now));
                if let Some(end) = &mut call.ended {
                    fix(end.at.get_or_insert(now));
                }
            }
            Write::Entry { change: Change::ToolEnded { end }, .. } => {
                fix(end.at.get_or_insert(now));
            }
            Write::Entry { .. } => {}
        },
        Report::Title { .. }
        | Report::Step { .. }
        | Report::Link { .. }
        | Report::Queued { .. }
        | Report::Progress { .. }
        | Report::Settled { .. } => {}
    }
    Ok(report)
}

pub fn known(run: &Run) -> Vec<Known> {
    let steps = run.steps().iter().filter_map(|step| {
        let now = step.current()?;
        Some(Known {
            step: step.info.id.clone(),
            attempt: now.number,
            next: now.transcript().map_or(0, |talk| talk.next()),
            started: now.started_at.is_some(),
            ended: now.ended.is_some(),
        })
    });
    steps.collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ProjectId,
        run::{Outcome, RunId, StepInfo, StepKind},
    };

    const NOW: u64 = 1000;

    #[test]
    fn a_program_from_outside_does_not_choose_the_future() {
        let step: Id = "a".try_into().unwrap();
        for (said, kept) in [(0, NOW), (u64::MAX, NOW), (7, 7)] {
            let started = Report::Started { step: step.clone(), attempt: 1, at: said };
            let expected = Report::Started { step: step.clone(), attempt: 1, at: kept };
            assert_eq!(admitted(started, NOW), Ok(expected));
            assert_eq!(admitted(Report::Closed { at: said }, NOW), Ok(Report::Closed { at: kept }));
        }
    }

    #[test]
    fn it_only_tells_its_own_work() {
        for report in [
            Report::Project { project: Some(ProjectId(1)) },
            Report::Archived { archived: true },
            Report::Connected { can: Abilities::default() },
            Report::Disconnected,
        ] {
            assert_eq!(admitted(report, NOW), Err(Rejected::NotAllowed));
        }
    }

    #[test]
    fn whoever_returns_learns_where_it_was() {
        let id = RunId::External(1);
        let (program, can) = (Some("ci".into()), Abilities::default());
        let mut run = Run::new(id, program, "x".into(), can, 0).unwrap();
        let step = |id: &str| StepInfo {
            id: id.try_into().unwrap(),
            parent: None,
            name: "x".into(),
            kind: StepKind::Command,
            engine: None,
            worktree: None,
        };
        let id = step("a").id;
        for report in [
            Report::Step { step: step("a") },
            Report::Step { step: step("b") },
            Report::Started { step: id.clone(), attempt: 1, at: 1 },
        ] {
            run.apply(report).unwrap();
        }
        let content = Content::Agent { text: "x".into() };
        let write = Write::Entry { position: 0, id: 0.into(), change: Change::Add { content } };
        run.apply(Report::Write { step: id.clone(), attempt: 1, write }).unwrap();
        let mut expected =
            Known { step: id.clone(), attempt: 1, next: 1, started: true, ended: false };
        assert_eq!(known(&run), std::slice::from_ref(&expected));
        let (error, result, outcome) = (None, String::new(), Outcome::Done);
        run.apply(Report::Ended { step: id, attempt: 1, at: 2, outcome, error, result }).unwrap();
        expected.ended = true;
        assert_eq!(known(&run), [expected]);
    }
}
