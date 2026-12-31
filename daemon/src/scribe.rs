use std::collections::HashMap;

use stardust_core::{
    Engine, Failure, Spent, ToolCall, ToolEnd,
    run::{
        Change, Content, Id, MAX_ENTRY_BYTES, Outcome, Parent, Report, StepInfo, StepKind, Write,
    },
    split_text,
};
use stardust_runtime::{run::RunEvent, tool_kind};

use crate::{
    engine::now_ms,
    text::{clip, visible_line},
};

const MAX_OPEN: usize = 1000;

#[derive(Debug)]
pub struct Scribe {
    step: Id,
    attempt: u32,
    next: u64,
    children: u32,
    tools: HashMap<String, (u64, Id)>,
    pub model: Option<String>,
}

impl Scribe {
    pub fn new(step: Id, attempt: u32) -> Self {
        Self { step, attempt, next: 0, children: 0, tools: HashMap::new(), model: None }
    }

    pub fn child(&mut self, name: &str, engine: &Engine) -> (Self, Vec<Report>) {
        self.children += 1;
        let id = format!("{}/{}/{}", self.step, self.attempt, self.children);
        let id: Id = id.try_into().expect("cabe: el del nodo es corto");
        let info = StepInfo {
            id: id.clone(),
            parent: Some(Parent { step: self.step.clone(), attempt: self.attempt }),
            name: name.into(),
            kind: StepKind::Agent,
            engine: Some(engine.clone()),
            worktree: None,
        };
        let started = Report::Started { step: id.clone(), attempt: 1, at: now_ms() };
        (Self::new(id, 1), vec![Report::Step { step: info }, started])
    }

    pub fn asked(&mut self, text: &str) -> Vec<Report> {
        self.write(text, |text| Content::Person { text, files: vec![] })
    }

    pub fn hear(&mut self, event: RunEvent) -> Vec<Report> {
        match event {
            RunEvent::Text(text) => self.write(&text, |text| Content::Agent { text }),
            RunEvent::StepStarted { id, tool, detail } => {
                let line = |text: &str, max| clip(&visible_line(&clip(text, max)), max);
                let (kind, started_at) = (tool_kind(&tool), Some(now_ms()));
                let (tool, detail) = (line(&tool, 80), line(&detail, 200));
                let call = ToolCall { kind, tool, detail, started_at, ..ToolCall::default() };
                let (report, place) = self.add(Content::Tool(call));
                if self.tools.len() >= MAX_OPEN {
                    self.tools.clear();
                }
                self.tools.insert(clip(&id, 100), place);
                vec![report]
            }
            RunEvent::StepEnded { id, failed } => {
                let ended = self.tools.remove(&clip(&id, 100)).map(|(position, id)| {
                    let end = ToolEnd::new(Some(now_ms()), failed);
                    self.entry(position, id, Change::ToolEnded { end })
                });
                ended.into_iter().collect()
            }
            RunEvent::Model(model) => {
                let model = clip(&visible_line(&model), 100);
                let known = !model.trim().is_empty();
                self.model = known.then(|| model.clone()).or(self.model.take());
                known.then(|| self.progress(Some(model), Spent::default())).into_iter().collect()
            }
            RunEvent::Spent(spent) => vec![self.progress(None, spent)],
            RunEvent::LogLines(_)
            | RunEvent::PermissionRequest { .. }
            | RunEvent::PermissionSettled { .. } => vec![],
        }
    }

    pub fn ended(self, outcome: Outcome, error: Option<Failure>, result: String) -> Report {
        let Self { step, attempt, .. } = self;
        Report::Ended { step, attempt, at: now_ms(), outcome, error, result }
    }

    fn progress(&self, model: Option<String>, spent: Spent) -> Report {
        let Spent { tokens, cost_usd } = spent;
        let (step, attempt) = (self.step.clone(), self.attempt);
        Report::Progress { step, attempt, model, tokens, cost_usd, log_lines: None }
    }

    fn write(&mut self, mut text: &str, content: impl Fn(String) -> Content) -> Vec<Report> {
        let mut reports = vec![];
        while !text.is_empty() {
            let (now, rest) = split_text(text, MAX_ENTRY_BYTES);
            reports.push(self.add(content(now.into())).0);
            text = rest;
        }
        reports
    }

    fn add(&mut self, content: Content) -> (Report, (u64, Id)) {
        let position = self.next;
        self.next += 1;
        let id: Id = position.to_string().try_into().expect("un número es un identificador");
        (self.entry(position, id.clone(), Change::Add { content }), (position, id))
    }

    fn entry(&self, position: u64, id: Id, change: Change) -> Report {
        let write = Write::Entry { position, id, change };
        Report::Write { step: self.step.clone(), attempt: self.attempt, write }
    }
}
