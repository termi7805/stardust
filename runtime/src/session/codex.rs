use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde_json::Value;
use stardust_core::{Attachment, Engine, Failure};

use super::{MAX_ERROR, Place, Provider, SessionEvent, offered};
use crate::{
    engines::{self, Launch},
    sandbox::Tools,
    text,
};

mod skills;

pub const READY: bool = true;

#[derive(Default)]
pub struct Codex {
    open: HashSet<String>,
    agents: VecDeque<(String, String)>,
    project: RefCell<Option<PathBuf>>,
}

impl Provider for Codex {
    fn kept(&self) -> &'static [(&'static str, &'static str)] {
        &[(".codex/sessions", ".codex/sessions")]
    }

    fn stays(&self) -> bool {
        false
    }

    fn launch(
        &self,
        tools: &Tools,
        engine: &Engine,
        place: &Place,
        resume: Option<&str>,
    ) -> Result<Launch> {
        let mut launch = engines::launch(tools, engine, &place.told, "")?;
        launch.args.retain(|arg| arg != "--ephemeral");
        if let Some(id) = resume {
            let stdin = launch.args.len() - 1;
            launch.args.splice(stdin..stdin, ["resume".into(), id.into()]);
        }
        self.project.replace(Some(place.path.clone()));
        Ok(launch)
    }

    fn message(&mut self, text: &str, _files: &[Attachment]) -> String {
        text.into()
    }

    fn parse(&mut self, event: &Value) -> Vec<SessionEvent> {
        let string = |v: &Value, max| text::one_line(v.as_str().unwrap_or_default(), max);
        let ended = |error| vec![SessionEvent::TurnEnded { cost_usd: 0., error }];
        let item = &event["item"];
        match event["type"].as_str() {
            Some("thread.started") => {
                self.open.clear();
                self.agents.clear();
                let started = SessionEvent::Started { id: string(&event["thread_id"], 200) };
                let project = self.project.get_mut().take();
                [started].into_iter().chain(project.map(|project| skills(&project))).collect()
            }
            Some("item.started") => self.step(item).into_iter().collect(),
            Some("item.completed") => match item["type"].as_str() {
                Some("collab_tool_call" | "sub_agent_activity") => self.agents(item),
                Some("agent_message") => paragraph(&item["text"]),
                Some("error") if item["severity"] != "warning" => paragraph(&item["message"]),
                _ => {
                    let mut events: Vec<_> = self.step(item).into_iter().collect();
                    let id = string(&item["id"], 100);
                    if self.open.remove(&id) {
                        let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                        events.push(SessionEvent::StepEnded { id, failed });
                    }
                    events
                }
            },
            Some("turn.completed") => ended(None),
            Some("turn.failed") => {
                let reason = event["error"]["message"].as_str().unwrap_or("?");
                ended(Some(Failure::other(text::truncate(text::clean(reason), MAX_ERROR))))
            }
            _ => vec![],
        }
    }

    fn lost(&self, error: &str) -> bool {
        error.contains("thread/resume failed")
            && ["no rollout found", "failed to read session metadata"]
                .iter()
                .any(|reason| error.contains(reason))
    }
}

impl Codex {
    fn agents(&mut self, item: &Value) -> Vec<SessionEvent> {
        let mut events: Vec<_> = self.step(item).into_iter().collect();
        let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
        let mut ended = |id, failed| events.push(SessionEvent::StepEnded { id, failed });
        if self.open.remove(&id) {
            match item["receiver_thread_ids"][0].as_str() {
                Some(thread) if item["status"] != "failed" => {
                    self.agents.push_back((text::one_line(thread, 100), id));
                }
                _ => ended(id, true),
            }
        }
        let finished = |state: &str| match state {
            "completed" | "shutdown" => Some(false),
            "errored" | "failed" | "interrupted" | "not_found" => Some(true),
            _ => None,
        };
        if let Some(failed) = item["kind"].as_str().and_then(finished)
            && let Some((_, id)) = self.agents.pop_front()
        {
            ended(id, failed);
        }
        for (thread, state) in item["agents_states"].as_object().into_iter().flatten() {
            if let Some(failed) = state["status"].as_str().and_then(finished)
                && let Some(at) = self.agents.iter().position(|(agent, _)| agent == thread)
                && let Some((_, id)) = self.agents.remove(at)
            {
                ended(id, failed);
            }
        }
        events
    }

    fn step(&mut self, item: &Value) -> Option<SessionEvent> {
        let (tool, input) = match item["type"].as_str()? {
            "command_execution" => ("Bash", &item["command"]),
            "file_change" => ("Edit", &item["changes"][0]["path"]),
            "mcp_tool_call" => ("MCP", &item["tool"]),
            "collab_tool_call" if item["tool"] == "spawn_agent" => ("Agent", &item["prompt"]),
            "web_search" => ("WebSearch", &item["query"]),
            _ => return None,
        };
        let id = text::one_line(item["id"].as_str().unwrap_or_default(), 100);
        let new = self.open.insert(id.clone());
        let detail = if input.is_null() { String::new() } else { engines::detail(input) };
        new.then(|| SessionEvent::Step { id, tool: tool.into(), detail })
    }
}

fn skills(project: &Path) -> SessionEvent {
    let all = skills::read(project);
    let all = all.iter().map(|skill| (&skill.name[..], Some(&skill.description[..])));
    SessionEvent::Commands(offered('$', all))
}

fn paragraph(text: &Value) -> Vec<SessionEvent> {
    let text = text::reveal(text.as_str().unwrap_or_default().trim());
    if text.is_empty() { vec![] } else { vec![SessionEvent::Text(format!("\n\n{text}"))] }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(lines: &str) -> Vec<SessionEvent> {
        let mut codex = Codex::default();
        lines.lines().flat_map(|l| codex.parse(&serde_json::from_str(l).unwrap())).collect()
    }

    fn step(id: &str, tool: &str, detail: &str) -> SessionEvent {
        SessionEvent::Step { id: id.into(), tool: tool.into(), detail: detail.into() }
    }

    #[test]
    fn subagents_work_until_codex_says_they_are_done() {
        let spawn = |phase: &str, id: &str, thread: &str, status: &str| {
            format!(
                r#"{{"type":"item.{phase}","item":{{"id":"{id}","type":"collab_tool_call","tool":"spawn_agent","receiver_thread_ids":["{thread}"],"prompt":null,"agents_states":{{}},"status":"{status}"}}}}"#
            )
        };
        let done = |phase: &str| {
            format!(
                r#"{{"type":"item.{phase}","item":{{"id":"item_9","type":"sub_agent_activity","kind":"completed"}}}}"#
            )
        };
        let wait = r#"{"type":"item.completed","item":{"id":"item_8","type":"collab_tool_call","tool":"wait","receiver_thread_ids":["t3"],"agents_states":{"t2":{"status":"running"},"t3":{"status":"errored"}},"status":"completed"}}"#;
        let lines = [
            spawn("started", "a", "t1", "in_progress"),
            spawn("completed", "a", "t1", "completed"),
            spawn("started", "b", "t2", "in_progress"),
            spawn("completed", "b", "t2", "completed"),
            spawn("completed", "c", "t3", "completed"),
            spawn("completed", "d", "", "failed"),
            wait.into(),
            done("started"),
            done("completed"),
        ];
        let ended = |id: &str, failed| SessionEvent::StepEnded { id: id.into(), failed };
        assert_eq!(
            replay(&lines.join("\n")),
            [
                step("a", "Agent", ""),
                step("b", "Agent", ""),
                step("c", "Agent", ""),
                step("d", "Agent", ""),
                ended("d", true),
                ended("c", true),
                ended("a", false),
            ]
        );
    }

    #[test]
    fn translates_turns() {
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-command.jsonl"));
        assert!(matches!(&events[0], SessionEvent::Started { id } if super::super::valid_id(id)));
        assert_eq!(
            events[1..],
            [
                SessionEvent::Text("\n\nVoy a mirar".into()),
                step("item_2", "Bash", "/bin/sh -lc 'ls /nada'"),
                SessionEvent::StepEnded { id: "item_2".into(), failed: true },
                SessionEvent::Text("\n\nrespuesta a cmd:ls_/nada".into()),
                SessionEvent::TurnEnded { cost_usd: 0., error: None },
            ]
        );
        let events =
            replay(include_str!("../../tests/fixtures/sessions/codex/resumed-patch.jsonl"));
        assert_eq!(
            events[1..3],
            [
                step("item_1", "Edit", "/worktree/nuevo.txt"),
                SessionEvent::StepEnded { id: "item_1".into(), failed: false },
            ]
        );
    }

    #[test]
    fn steps_start_once_and_text_is_clean() {
        let events = replay(
            r#"{"type":"item.completed","item":{"id":"i","type":"web_search","query":"q"}}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"a"}}
{"type":"thread.started","thread_id":"t"}
{"type":"item.started","item":{"id":"j","type":"command_execution","command":"b"}}
{"type":"item.completed","item":{"id":"k","type":"reasoning","text":"pienso"}}
{"type":"item.completed","item":{"id":"l","type":"agent_message","text":"ho\u202ela"}}"#,
        );
        assert_eq!(
            events,
            [
                step("i", "WebSearch", "q"),
                SessionEvent::StepEnded { id: "i".into(), failed: false },
                step("j", "Bash", "a"),
                SessionEvent::Started { id: "t".into() },
                step("j", "Bash", "b"),
                SessionEvent::Text("\n\nho⟨U+202E⟩la".into()),
            ]
        );
    }

    #[test]
    fn only_a_missing_conversation_is_lost() {
        let codex = Codex::default();
        assert!(codex.lost(include_str!("../../tests/fixtures/sessions/codex/lost.txt")));
        assert!(codex.lost(
            "Error: thread/resume: thread/resume failed: failed to read thread: thread-store \
             internal error: failed to read session metadata /x.jsonl: rollout at /x.jsonl is \
             empty (code -32603)"
        ));
        let limit = replay(include_str!("../../tests/fixtures/sessions/codex/usage-limit.jsonl"));
        let Some(SessionEvent::TurnEnded { error: Some(limit), .. }) = limit.last() else {
            panic!("{limit:?}");
        };
        let limit = &limit.raw();
        assert!(limit.contains("usage limit"));
        for other in [
            limit,
            "unexpected status 401 Unauthorized: fallo 401, url: http://127.0.0.1/v1/responses",
            "stream disconnected before completion: error sending request",
        ] {
            assert!(!codex.lost(other), "{other}");
        }
    }
}
