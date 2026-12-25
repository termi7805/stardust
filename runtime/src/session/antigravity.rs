use std::{cell::RefCell, time::Duration};

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Engine, Failure};

use super::{MAX_ERROR, Place, Provider, SessionEvent};
use crate::{
    acp::{Client, Update},
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

pub const READY: bool = true;

#[derive(Default)]
pub struct Antigravity {
    process: RefCell<Process>,
}

#[derive(Default)]
struct Process {
    client: Client,
    place: Option<String>,
}

impl Provider for Antigravity {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".gemini/antigravity-cli/conversations", ".gemini/antigravity-cli/conversations")]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut client = Client::for_engine(engine, resume);
        client.cwd = place.path.clone();
        self.process
            .replace(Process { client, place: resume.is_none().then(|| place.told.clone()) });
        engines::launch(tools, engine, &place.told, "")
    }

    fn message(&mut self, text: &str) -> String {
        let Process { client, place } = self.process.get_mut();
        match place.take() {
            Some(place) => client.prompt(&engines::with_place(&place, text)),
            None => client.prompt(text),
        }
        client.output()
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        self.process.get_mut().client.receive(event).into_iter().filter_map(translate).collect()
    }

    fn reply(&mut self) -> String {
        self.process.get_mut().client.output()
    }

    fn busy(&self) -> bool {
        self.process.borrow().client.busy()
    }

    fn broken(&self) -> bool {
        self.process.borrow().client.broken()
    }

    fn lost(&self, error: &str) -> bool {
        error.starts_with("Failed to read session ")
    }

    fn start_limit(&self) -> Option<Duration> {
        Some(Duration::from_secs(5 * 60))
    }

    fn moving(&self) -> bool {
        self.process.borrow().client.working()
    }
}

fn translate(update: Update) -> Option<SessionEvent> {
    Some(match update {
        Update::Started(id) => SessionEvent::Started { id },
        Update::Model(model) => SessionEvent::Model(text::one_line(&model, 100)),
        Update::Text { text, new } => {
            let text = text::reveal(&text);
            SessionEvent::Text(if new { format!("\n\n{text}") } else { text })
        }
        Update::Tool { id, name, input } => SessionEvent::Step {
            id: text::one_line(&id, 100),
            tool: text::one_line(&name, 100),
            detail: engines::detail(&input),
        },
        Update::ToolEnded { id, failed, .. } => {
            SessionEvent::StepEnded { id: text::one_line(&id, 100), failed }
        }
        Update::Usage(_) => return None,
        Update::Ended(outcome) => {
            let error = outcome.err();
            let error = error.map(|e| Failure::other(text::truncate(text::clean(&e), MAX_ERROR)));
            SessionEvent::TurnEnded { cost_usd: 0., error }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/acp/antigravity/", $name))
        };
    }

    fn replay(agent: &mut Antigravity, lines: &str) -> Vec<SessionEvent> {
        lines.lines().flat_map(|l| agent.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn resuming(id: &str) -> Antigravity {
        let process = Process { client: Client::new(None, Some(id)), place: None };
        Antigravity { process: process.into() }
    }

    #[test]
    fn translates_recordings() {
        let mut agent = Antigravity::default();
        agent.message("HERRAMIENTA");
        agent.message("hola");
        assert!(!agent.moving());
        let events = replay(&mut agent, recording!("two-turns.jsonl"));
        let [SessionEvent::Started { id }, SessionEvent::Model(model), rest @ ..] = &events[..]
        else {
            panic!("{events:?}")
        };
        assert!(super::super::valid_id(id) && model == "gemini-4-neon-high");
        let SessionEvent::Step { id, tool, detail } = &rest[0] else { panic!("{rest:?}") };
        assert_eq!((&tool[..], &detail[..]), ("run_command", "echo hola"));
        let text = || SessionEvent::Text("\n\nrespuesta final".into());
        let ended = || SessionEvent::TurnEnded { cost_usd: 0., error: None };
        let step = SessionEvent::StepEnded { id: id.clone(), failed: false };
        assert_eq!(rest[1..], [step, text(), ended(), text(), ended()]);
        assert!(agent.moving() && !agent.busy());
    }

    #[test]
    fn subagents_work_until_the_turn_ends() {
        let mut agent = Antigravity::default();
        agent.message("uno");
        let events = replay(&mut agent, recording!("subagents.jsonl"));
        let started: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::Step { id, tool, detail } => Some((id, &tool[..], &detail[..])),
                _ => None,
            })
            .collect();
        let [(one, ..), (two, ..)] = started[..] else { panic!("{events:?}") };
        let tool = "invoke_subagent";
        let details = ["Core Auditor: SUBTAREA uno", "App Auditor: SUBTAREA dos FALLA"];
        assert_eq!(started, [(one, tool, details[0]), (two, tool, details[1])]);
        let ended = |id: &String| SessionEvent::StepEnded { id: id.clone(), failed: false };
        let end = SessionEvent::TurnEnded { cost_usd: 0., error: None };
        assert_eq!(events[events.len() - 3..], [ended(one), ended(two), end]);
        let count = events.iter().filter(|e| matches!(e, SessionEvent::StepEnded { .. })).count();
        assert_eq!(count, 2);
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let agent = Antigravity::default();
        assert!(agent.lost("Failed to read session x; retry, or load it with session/load"));
        for error in [
            "You have exhausted your quota on this model.",
            "Authentication required",
            "Unknown model ID: x",
            "cancelled",
        ] {
            assert!(!agent.lost(error), "{error}");
        }
        let mut agent = Antigravity::default();
        agent.message("uno");
        let events = replay(&mut agent, recording!("not-logged-in.jsonl"));
        let error = Some(Failure::other("Authentication required"));
        assert_eq!(events, [SessionEvent::TurnEnded { cost_usd: 0., error }]);
        assert!(agent.broken() && !agent.moving());
    }

    #[test]
    fn a_new_conversation_learns_the_place() {
        let told = |agent: &mut Antigravity| {
            agent.message("uno");
            replay(
                agent,
                recording!("two-turns.jsonl").split_inclusive("\"id\":2}").next().unwrap(),
            );
            agent.reply().contains("worktree aislado")
        };
        let process = Process { place: Some("un worktree aislado".into()), ..Process::default() };
        assert!(told(&mut Antigravity { process: process.into() }));
        assert!(!told(&mut resuming("x")));
    }
}
