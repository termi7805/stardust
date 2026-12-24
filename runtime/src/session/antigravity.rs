use std::{cell::RefCell, collections::HashSet, time::Duration};

use anyhow::Result;
use serde_json::{Value, json};
use stardust_core::{Engine, Failure};

use super::{MAX_ERROR, Provider, SessionEvent};
use crate::{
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
    resume: Option<String>,
    placed: bool,
    moving: bool,
    open: HashSet<String>,
    writing: Option<String>,
}

impl Provider for Antigravity {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".gemini/antigravity-cli/conversations", ".gemini/antigravity-cli/conversations")]
    }

    fn stays(&self) -> bool {
        true
    }

    fn launch(&self, tools: &Tools, engine: &Engine, resume: Option<&str>) -> Result<Launch> {
        let resume = resume.map(str::to_owned);
        let mut launch = engines::launch(tools, engine, "")?;
        launch.args.push("--disable-slash-commands".into());
        launch.args.extend(resume.iter().map(|id| format!("--conversation={id}")));
        self.process.replace(Process { placed: resume.is_some(), resume, ..Default::default() });
        Ok(launch)
    }

    fn message(&mut self, text: &str) -> String {
        let placed = std::mem::replace(&mut self.process.get_mut().placed, true);
        let text = if placed { text.to_owned() } else { engines::with_place(text) };
        let message = json!({ "role": "user", "content": text });
        format!("{}\n", json!({ "event": "user", "message": message }))
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        self.process.get_mut().parse(event)
    }

    fn lost(&self, error: &str) -> bool {
        error.lines().any(|line| {
            let line = line.trim();
            let line = line.strip_prefix("error: ").unwrap_or(line);
            line.starts_with("conversation \"") && line.ends_with("\" not found")
        })
    }

    fn start_limit(&self) -> Option<Duration> {
        Some(Duration::from_secs(5 * 60))
    }

    fn moving(&self) -> bool {
        self.process.borrow().moving
    }
}

impl Process {
    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        match event["event"].as_str() {
            Some("init") => {
                let id = event["conversation_id"].as_str().unwrap_or_default();
                if let Some(old) = self.resume.take().filter(|old| old != id) {
                    let error = Some(Failure::other(format!("conversation \"{old}\" not found")));
                    return vec![SessionEvent::TurnEnded { cost_usd: 0., error }];
                }
                let model = event["init"]["model"].as_str();
                let model = model.map(|m| SessionEvent::Model(text::one_line(m, 100)));
                [SessionEvent::Started { id: id.into() }].into_iter().chain(model).collect()
            }
            Some("step_update") => self.step(&event["step_update"]),
            Some("result") => {
                self.moving = true;
                self.open.clear();
                let result = &event["result"];
                let error = (result["status"] != "SUCCESS").then(|| {
                    let reason = result["error"].as_str().or(result["status"].as_str());
                    Failure::other(text::truncate(text::clean(reason.unwrap_or("?")), MAX_ERROR))
                });
                vec![SessionEvent::TurnEnded { cost_usd: 0., error }]
            }
            _ => vec![],
        }
    }

    fn step(&mut self, step: &Value) -> Vec<SessionEvent> {
        let kind = step["step_type"].as_str().unwrap_or_default();
        self.moving |= !matches!(kind, "user_input" | "system_message");
        let conversation = step["conversation_id"].as_str().unwrap_or_default();
        let id = text::one_line(&format!("{}-{conversation}", step["step_index"]), 100);
        let mut events = vec![];
        if let Some(text) = step["text_delta"].as_str() {
            if self.writing.as_ref() != Some(&id) {
                self.writing = Some(id.clone());
                events.push(SessionEvent::Text("\n\n".into()));
            }
            events.push(SessionEvent::Text(text::reveal(text)));
        }
        if kind == "tool" {
            if self.open.insert(id.clone()) {
                events.push(SessionEvent::Step {
                    id: id.clone(),
                    tool: text::one_line(step["tool_name"].as_str().unwrap_or("?"), 100),
                    detail: engines::detail(&step["tool_info"]["parameters"]),
                });
            }
            if step["state"] != "ACTIVE" {
                self.open.remove(&id);
                events.push(SessionEvent::StepEnded { id, failed: step["state"] == "ERROR" });
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! recording {
        ($name:literal) => {
            include_str!(concat!("../../tests/fixtures/sessions/antigravity/", $name))
        };
    }

    fn replay(agent: &mut Antigravity, lines: &str) -> Vec<SessionEvent> {
        lines.lines().flat_map(|l| agent.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn resuming(id: &str) -> Antigravity {
        let process = Process { resume: Some(id.into()), placed: true, ..Default::default() };
        Antigravity { process: process.into() }
    }

    fn id_of(lines: &str) -> String {
        let init: Value = serde_json::from_str(lines.lines().next().unwrap()).unwrap();
        init["conversation_id"].as_str().unwrap().into()
    }

    fn ended(events: &[SessionEvent]) -> Vec<Option<String>> {
        let error = |e: &SessionEvent| match e {
            SessionEvent::TurnEnded { error, .. } => Some(error.as_ref().map(Failure::raw)),
            _ => None,
        };
        events.iter().filter_map(error).collect()
    }

    #[test]
    fn translates_recordings() {
        let events = replay(&mut Antigravity::default(), recording!("two-turns.jsonl"));
        let id = id_of(recording!("two-turns.jsonl"));
        assert_eq!(events[0], SessionEvent::Started { id: id.clone() });
        let text = |events: &[SessionEvent]| -> String {
            let text = |e: &SessionEvent| match e {
                SessionEvent::Text(text) => Some(text.clone()),
                _ => None,
            };
            events.iter().filter_map(text).collect()
        };
        assert_eq!(text(&events), "\n\nveo PRIMERO\n\n\nveo PRIMERO+SEGUNDO\n");
        let steps: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                SessionEvent::Step { tool, detail, .. } => Some(format!("{tool}: {detail}")),
                SessionEvent::StepEnded { failed, .. } => Some(format!("mal: {failed}")),
                _ => None,
            })
            .collect();
        assert_eq!(steps, ["run_command: echo hola", "mal: false"]);
        assert_eq!(ended(&events), [None, None]);

        assert_eq!(id_of(recording!("resumed.jsonl")), id);
        let events = replay(&mut resuming(&id), recording!("resumed.jsonl"));
        assert_eq!(text(&events), "\n\nveo PRIMERO+SEGUNDO+TERCERO\n");
        assert_eq!(ended(&events), [None]);
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let lost = |lines| {
            let mut agent = resuming(&id_of(recording!("resumed.jsonl")));
            let errors = ended(&replay(&mut agent, lines));
            agent.lost(errors[0].as_ref().unwrap())
        };
        assert!(lost(recording!("lost.jsonl")));
        assert!(!lost(recording!("unauthenticated.jsonl")));

        let agent = Antigravity::default();
        assert!(
            agent.lost("Antigravity terminó con código 1\nerror: conversation \"x\" not found\n")
        );
        for error in [
            "agent executor error: generating and executing: Error 429, Message: quota, Status: RESOURCE_EXHAUSTED, Details: []",
            "There was a network issue connecting to the server, please try again.",
            "authentication failed or timed out",
            "Error 404, Message: model not found, Status: NOT_FOUND",
            "interrupted",
        ] {
            assert!(!agent.lost(error), "{error}");
        }

        let events = replay(&mut resuming("otra"), recording!("resumed.jsonl"));
        assert!(agent.lost(ended(&events)[0].as_ref().unwrap()));
    }

    #[test]
    fn echoes_are_not_signs_of_life() {
        let mut agent = Antigravity::default();
        let mut lines = recording!("unauthenticated.jsonl").lines();
        for kind in ["\"init\"", "user_input", "system_message", "error_message"] {
            assert!(!agent.moving(), "{kind}");
            let line = lines.next().unwrap();
            assert!(line.contains(kind), "{line}");
            replay(&mut agent, line);
        }
        assert!(agent.moving());
    }

    #[test]
    fn a_new_conversation_learns_the_place() {
        let mut agent = Antigravity::default();
        assert!(agent.message("uno").contains("worktree"));
        assert!(!agent.message("dos").contains("worktree"));
        assert!(!resuming("x").message("tres").contains("worktree"));
    }
}
