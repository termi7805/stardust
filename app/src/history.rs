use std::{fs, path::Path, process::Command, time::Duration};

use serde::{Deserialize, Serialize};
use stardust_core::{Backend, Job, NodeId, NodeKind};
use stardust_texts::t;

use crate::{
    git,
    review::{self, Level, MAX_NAME, MAX_TEXT},
    rules::{LIMIT, Place, Snag, ask, told},
    talk::Session,
    text::{clean, clean_block, model_label, split_model},
};

const FORMAT: u32 = 1;
const SHORT: Duration = Duration::from_secs(20);
const MOST_RULES: usize = 200;
const MOST_AUTHORS: usize = 20;
const MOST_GUIDELINES: usize = 100;
const MOST_FILES: usize = 10;
const MOST_MISTAKES: usize = 10;
const OVERRIDE: &str = "AGENTS.override.md";
const SHARED: &str = "AGENTS.md";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Author {
    pub agent: Backend,
    pub model: Option<String>,
}

fn word(agent: Backend) -> &'static str {
    match agent {
        Backend::Claude => "claude",
        Backend::Codex => "codex",
        Backend::Opencode => "opencode",
        Backend::Antigravity => "antigravity",
    }
}

impl Author {
    fn new(agent: Backend, model: Option<&str>) -> Self {
        let plain = |model: &str| {
            let model = model.split('#').next().unwrap_or(model);
            split_model(agent, model).0.to_owned()
        };
        Self { agent, model: model.map(plain) }
    }

    pub fn of_session(session: &Session) -> Self {
        let model = session.model.as_ref().or(session.engine.model.as_ref());
        Self::new(session.engine.backend, model.map(String::as_str))
    }

    pub fn before(job: &Job, gate: &NodeId) -> Option<Self> {
        let mut pending = vec![gate];
        let mut seen: Vec<&NodeId> = vec![];
        let mut authors = vec![];
        while let Some(id) = pending.pop() {
            for node in job.upstream(id) {
                if seen.contains(&&node.spec.id) {
                    continue;
                }
                seen.push(&node.spec.id);
                pending.push(&node.spec.id);
                if node.skipped || node.diff.files == 0 {
                    continue;
                }
                let NodeKind::Agent { engine, .. } = &node.spec.kind else { return None };
                if !node.past.is_empty() {
                    return None;
                }
                let model = node.model.as_ref().or(engine.model.as_ref());
                authors.push(Self::new(engine.backend, model.map(String::as_str)));
            }
        }
        Self::common(&authors)
    }

    pub fn common(all: &[Self]) -> Option<Self> {
        let first = all.first()?;
        if all.iter().any(|one| one.agent != first.agent) {
            return None;
        }
        let same = all.iter().all(|one| one.model == first.model);
        Some(Self { agent: first.agent, model: first.model.clone().filter(|_| same) })
    }

    pub fn words(&self) -> Vec<String> {
        let agent = format!("--agent={}", word(self.agent));
        let model = self.model.as_ref().map(|model| format!("--model={model}"));
        std::iter::once(agent).chain(model).collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Info {
    history_format: Option<u32>,
    #[serde(default)]
    earlier_result: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offers {
    pub history: bool,
    pub earlier: bool,
}

fn format_of(answer: &[u8]) -> Option<u32> {
    serde_json::from_slice::<Info>(answer).ok()?.history_format
}

pub fn offers(program: &Path) -> Offers {
    let mut command = Command::new(program);
    command.arg("info");
    let answer = review::run(command, SHORT).ok();
    let info = answer.and_then(|(_, answer, _)| serde_json::from_slice::<Info>(&answer).ok());
    info.map_or_else(Offers::default, |info| Offers {
        history: info.history_format == Some(FORMAT),
        earlier: info.earlier_result,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct By {
    agent: Option<String>,
    model: Option<String>,
    pub changes: usize,
    pub of: usize,
    pub few: bool,
}

impl By {
    pub fn backend(&self) -> Option<Backend> {
        Backend::ALL.into_iter().find(|one| Some(word(*one)) == self.agent.as_deref())
    }

    pub fn name(&self) -> Option<String> {
        let agent = match self.backend() {
            Some(backend) => backend.label().to_owned(),
            None => self.agent.clone()?,
        };
        let model = self.model.as_deref().map(model_label);
        Some(model.map_or(agent.clone(), |model| format!("{agent} · {model}")))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Failure {
    rule: String,
    name: Option<String>,
    pub severity: Level,
    pub changes: usize,
    pub of: usize,
    pub repeats: bool,
    pub authors: Vec<By>,
}

impl Failure {
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.rule)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Kept {
    pub reviewed: usize,
    pub few: bool,
    #[serde(rename = "rules")]
    pub failures: Vec<Failure>,
}

#[derive(Deserialize)]
struct Damage {
    text: String,
}

#[derive(Deserialize)]
struct Told {
    format: u32,
    on: bool,
    projects: Vec<Kept>,
    mistakes: Vec<Damage>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Suggested,
    Accepted,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trend {
    Lower,
    Higher,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Effect {
    pub trend: Trend,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Guideline {
    pub id: String,
    pub state: State,
    pub text: String,
    pub reason: String,
    pub files: Vec<String>,
    pub effect: Option<Effect>,
    #[serde(skip)]
    pub uncommitted: Vec<String>,
}

#[derive(Deserialize)]
struct Listed {
    format: u32,
    guidelines: Vec<Guideline>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct History {
    pub on: bool,
    pub any: bool,
    pub kept: Option<Kept>,
    pub mistakes: Vec<String>,
    pub guidelines: Vec<Guideline>,
    pub overridden: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Addition {
    pub file: String,
    pub creates: bool,
    pub line: usize,
    pub adds: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Offer {
    format: u32,
    pub id: String,
    pub changes: Vec<Addition>,
    code: String,
    #[serde(skip)]
    pub renewed: bool,
}

fn plain(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
}

fn other_format() -> Snag {
    Snag::Failed(t!(findings.other_format).into())
}

fn shorten(text: &mut String, max: usize) {
    *text = clean(text, max);
}

fn run(place: &Place, args: &[&str], limit: Duration) -> Result<Vec<u8>, Snag> {
    let outside = match place {
        Place::Default => None,
        Place::Project(folder) => Some(folder.as_path()),
    };
    let program = review::program(outside).ok_or(Snag::Missing)?;
    ask(Command::new(program), &place.folder(), args, limit)
}

impl Kept {
    fn tidy(&mut self) {
        self.failures.truncate(MOST_RULES);
        for Failure { rule, name, authors, .. } in &mut self.failures {
            shorten(rule, MAX_TEXT);
            name.iter_mut().for_each(|name| shorten(name, MAX_NAME));
            name.take_if(|name| name.is_empty());
            authors.truncate(MOST_AUTHORS);
            let names = authors.iter_mut().flat_map(|one| [&mut one.agent, &mut one.model]);
            names.flatten().for_each(|name| shorten(name, MAX_NAME));
        }
    }
}

impl History {
    pub fn read(place: &Place) -> Result<Self, Snag> {
        match format_of(&run(place, &["info"], SHORT)?) {
            Some(FORMAT) => {}
            None => return Err(Snag::Older),
            Some(_) => return Err(other_format()),
        }
        let Place::Project(folder) = place else {
            return Self::parse(&run(place, &["history", "--all", "--format", "json"], LIMIT)?)
                .map(|history| Self { kept: None, ..history });
        };
        let mut history = Self::parse(&run(place, &["history", "--format", "json"], LIMIT)?)?;
        if history.mistakes.is_empty() {
            let listed = run(place, &["guidelines", "--format", "json"], LIMIT)?;
            history.guidelines = Self::listed(&listed)?;
        }
        for one in &mut history.guidelines {
            let is_there = |file: &String| {
                let text = git::text_at(folder, "HEAD", file).unwrap_or_default();
                text.lines().any(|line| line.trim_end() == format!("- {}", one.text))
            };
            one.uncommitted = one.files.iter().filter(|file| !is_there(file)).cloned().collect();
        }
        history.overridden = fs::symlink_metadata(folder.join(OVERRIDE)).is_ok();
        Ok(history)
    }

    fn parse(answer: &[u8]) -> Result<Self, Snag> {
        let Told { format, on, projects, mistakes } = told(answer)?;
        if format != FORMAT {
            return Err(other_format());
        }
        let any = !projects.is_empty() || !mistakes.is_empty();
        let mut kept = projects.into_iter().next();
        kept.iter_mut().for_each(Kept::tidy);
        let mistakes = mistakes.iter().take(MOST_MISTAKES);
        let mistakes = mistakes.map(|one| clean(&one.text, MAX_TEXT)).collect();
        Ok(Self { on, any, kept, mistakes, guidelines: vec![], overridden: false })
    }

    fn listed(answer: &[u8]) -> Result<Vec<Guideline>, Snag> {
        let Listed { format, mut guidelines } = told(answer)?;
        if format != FORMAT {
            return Err(other_format());
        }
        guidelines.retain(|one| plain(&one.id));
        guidelines.truncate(MOST_GUIDELINES);
        for one in &mut guidelines {
            one.files.truncate(MOST_FILES);
            one.files.iter_mut().for_each(|file| shorten(file, MAX_NAME));
            let effect = one.effect.iter_mut().map(|effect| &mut effect.text);
            effect.chain([&mut one.text, &mut one.reason]).for_each(|text| shorten(text, MAX_TEXT));
        }
        Ok(guidelines)
    }

    pub fn turn(place: &Place, on: bool) -> Result<(), Snag> {
        run(place, &["history", if on { "on" } else { "off" }], LIMIT).map(drop)
    }

    pub fn delete(place: &Place) -> Result<(), Snag> {
        let all: &[&str] = if *place == Place::Default { &["--all"] } else { &[] };
        run(place, &[&["history", "delete"], all].concat(), LIMIT).map(drop)
    }

    pub fn reject(place: &Place, id: &str) -> Result<(), Snag> {
        run(place, &["guidelines", "reject", id], LIMIT).map(drop)
    }

    pub fn remove(place: &Place, id: &str) -> Result<(), Snag> {
        run(place, &["guidelines", "remove", id], LIMIT).map(drop)
    }
}

impl Offer {
    pub fn read(place: &Place, id: &str) -> Result<Self, Snag> {
        Self::parse(&run(place, &["guidelines", "accept", id, "--format", "json"], LIMIT)?)
    }

    fn parse(answer: &[u8]) -> Result<Self, Snag> {
        let mut offer: Self = told(answer)?;
        let sound = plain(&offer.id) && plain(&offer.code);
        let long = |one: &Addition| one.adds.chars().count() > MAX_TEXT;
        let odd = offer.changes.len() > MOST_FILES || offer.changes.iter().any(long);
        if offer.format != FORMAT || !sound || odd {
            return Err(other_format());
        }
        for Addition { file, adds, .. } in &mut offer.changes {
            shorten(file, MAX_NAME);
            *adds = clean_block(adds, MAX_TEXT);
        }
        Ok(offer)
    }

    pub fn accept(&self, place: &Place) -> Result<Option<Self>, Snag> {
        let refused =
            match run(place, &["guidelines", "accept", &self.id, "--confirm", &self.code], LIMIT) {
                Ok(_) => return Ok(None),
                Err(snag @ Snag::Refused(_)) => snag,
                Err(snag) => return Err(snag),
            };
        match Self::read(place, &self.id) {
            Ok(now) if now.code != self.code => Ok(Some(Self { renewed: true, ..now })),
            _ => Err(refused),
        }
    }

    pub fn touches_shared(&self) -> bool {
        self.changes.iter().any(|one| one.file == SHARED)
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::{DeliveryKind, DiffStat, Engines, JobId, JobSpec, Workflow};

    use super::*;

    const KEPT: &str = r#"{"format":1,"on":true,"folder":"/x","mistakes":[],"projects":[
        {"id":"0123456789abcdef","path":"/p","reviewed":12,"few":false,"rules":[
            {"rule":"stardome:traps/swallowed-error","name":"Ignored error\u202e",
             "module":"stardome:traps","severity":"medium","changes":4,"of":12,"findings":5,
             "repeats":true,"authors":[
                {"agent":"claude","model":"claude-opus-5-6","changes":3,"of":9,"findings":4,
                 "few":true},
                {"agent":null,"model":null,"changes":1,"of":3,"findings":1,"few":true},
                {"agent":"other","model":null,"changes":1,"of":3,"findings":1,"few":true}]},
            {"rule":"rules/no-http","name":null,"module":"rules","severity":"low","changes":1,
             "of":12,"findings":1,"repeats":false,"authors":[]}],"changes":[]}]}"#;
    const LISTED: &str = r#"{"format":1,"on":true,"project":"x","reviewed":12,"guidelines":[
        {"id":"handle-errors","state":"accepted","text":"Handle.","reason":"Why.","rules":["r"],
         "changes":4,"of":12,"decided":"2026-12-27","files":["AGENTS.md"],
         "effect":{"trend":"unclear","before":{"changes":1,"of":2},"after":{"changes":1,"of":2},
                   "sameAuthors":true,"text":"Could be chance."}},
        {"id":"--confirm","state":"suggested","text":"x","reason":"y","rules":[],"changes":3,
         "of":3,"decided":null,"files":[],"effect":null}]}"#;
    const OFFER: &str = r#"{"format":1,"state":"offered","id":"handle-errors","text":"Handle.",
        "code":"01234567","changes":[
            {"file":"AGENTS.md","creates":true,"line":1,"adds":"H\n\n- Handle.\n"}]}"#;

    #[test]
    fn what_repeats_is_read_with_who_did_it() {
        let history = History::parse(KEPT.as_bytes()).unwrap();
        let kept = history.kept.unwrap();
        assert_eq!((history.on, kept.reviewed, kept.failures.len()), (true, 12, 2));
        let [first, second] = &kept.failures[..] else { panic!() };
        assert_eq!((first.name(), second.name()), ("Ignored error‹U+202E›", "rules/no-http"));
        let names: Vec<_> = first.authors.iter().map(By::name).collect();
        let claude = "Claude Code · Opus 5.6".to_owned();
        assert_eq!(names, [Some(claude), None, Some("other".into())]);
        assert_eq!(first.authors[0].backend(), Some(Backend::Claude));
        let none = r#"{"format":1,"on":false,"projects":[],"mistakes":[{"id":"a","text":"bad"}]}"#;
        let none = History::parse(none.as_bytes()).unwrap();
        assert!(!none.on && none.any && none.kept.is_none() && none.mistakes == ["bad"]);
    }

    #[test]
    fn guidelines_and_offers_are_read() {
        let listed = History::listed(LISTED.as_bytes()).unwrap();
        let [one] = &listed[..] else { panic!("{listed:?}") };
        let trend = one.effect.as_ref().map(|effect| effect.trend);
        assert_eq!((one.state, trend), (State::Accepted, Some(Trend::Unknown)));
        let offer = Offer::parse(OFFER.as_bytes()).unwrap();
        assert!(offer.touches_shared() && !offer.renewed);
        assert_eq!(offer.changes[0].adds, "H\n\n- Handle.");
        let long = OFFER.replace("- Handle.", &"x".repeat(MAX_TEXT));
        for odd in [long, OFFER.replace("01234567", "--file"), OFFER.replace(":1,\"st", ":2,\"st")]
        {
            assert!(matches!(Offer::parse(odd.as_bytes()), Err(Snag::Failed(_))), "{odd}");
        }
    }

    #[test]
    fn an_older_stardome_is_told_apart() {
        assert_eq!(format_of(br#"{"version":"0.1.0","summaryFormat":1}"#), None);
        assert_eq!(format_of(br#"{"version":"0.1.0","historyFormat":1}"#), Some(FORMAT));
    }

    #[test]
    fn names_are_always_the_same() {
        let author = |agent, model| Author::new(agent, model).words();
        let words = author(Backend::Antigravity, Some("gemini-3-pro-high"));
        assert_eq!(words, ["--agent=antigravity", "--model=gemini-3-pro"]);
        let words = author(Backend::Opencode, Some("a/b-1#high"));
        assert_eq!(words, ["--agent=opencode", "--model=a/b-1"]);
        assert_eq!(author(Backend::Codex, None), ["--agent=codex"]);
        let one = |agent, model| Author::new(agent, Some(model));
        let (a, b) = (one(Backend::Claude, "a"), one(Backend::Claude, "b"));
        assert_eq!(Author::common(&[a.clone(), a.clone()]), Some(a.clone()));
        let same_agent = Author { agent: Backend::Claude, model: None };
        assert_eq!(Author::common(&[a.clone(), b]), Some(same_agent));
        assert_eq!(Author::common(&[a, one(Backend::Codex, "a")]), None);
        assert_eq!(Author::common(&[]), None);
    }

    #[test]
    fn a_workflow_only_has_an_author_if_a_single_agent_changed_things() {
        let spec = JobSpec {
            name: "x".into(),
            repo: "/r".into(),
            base_branch: "main".into(),
            task: "x".into(),
            delivery: DeliveryKind::Merge,
            workflow: Workflow::standard("", "true", &Engines::default()),
        };
        let mut job = Job::new(JobId(1), spec, 0).unwrap();
        let is_gate = |kind: &NodeKind| *kind == NodeKind::Gate;
        let gate = job.nodes.iter().find(|node| is_gate(&node.spec.kind)).unwrap().spec.id.clone();
        assert_eq!(Author::before(&job, &gate), None, "nadie ha cambiado nada");
        let at = |job: &Job, wanted: fn(&NodeKind) -> bool| {
            job.nodes.iter().position(|node| wanted(&node.spec.kind)).unwrap()
        };
        let agent = at(&job, |kind| matches!(kind, NodeKind::Agent { .. }));
        let command = at(&job, |kind| matches!(kind, NodeKind::Command { .. }));
        let changed = DiffStat { files: 1, ..DiffStat::default() };
        job.nodes[agent].diff = changed;
        job.nodes[agent].model = Some("claude-x".into());
        let author = Author::before(&job, &gate).unwrap();
        assert_eq!(author.words(), ["--agent=claude", "--model=claude-x"]);
        job.nodes[command].diff = changed;
        assert_eq!(Author::before(&job, &gate), None, "una orden también ha cambiado cosas");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_told_to_a_stardome_that_would_not_understand_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("stardome");
        for (answer, kept) in [("{}", false), (r#"{"historyFormat":1}"#, true)] {
            fs::write(&program, format!("#!/bin/sh\necho '{answer}'\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(offers(&program).history, kept);
        }
    }
}
