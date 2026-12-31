use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Backend;

pub const MAX_LINE_BYTES: usize = 64 * 1024;
pub const MAX_TEXT_BYTES: usize = 2 * 1024;
pub const MAX_NAME_BYTES: usize = 120;
pub const MAX_PATH_BYTES: usize = 1024;
pub const MAX_RUNS: usize = 300;
pub const MAX_GROUPS: usize = 60;
pub const MAX_TOOLS: usize = 40;
pub const MAX_SUBAGENTS: usize = 60;
pub const KEEP_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const TOGETHER_MS: u64 = 2000;
const CROSSED_MS: u64 = 500;

pub fn socket_path(runtime: &Path) -> PathBuf {
    runtime.join("stardust").join("watch.sock")
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Process {
    pub pid: u32,
    pub born: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub program: Option<String>,
    pub process: Process,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heard {
    pub at: u64,
    #[serde(default)]
    pub backend: Backend,
    pub session: String,
    pub process: Process,
    pub origin: Option<Origin>,
    pub headless: bool,
    pub folder: PathBuf,
    pub branch: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub moment: Moment,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Moment {
    Started,
    Asked { text: Option<String> },
    Tool { name: String },
    SubagentStarted { id: String, kind: String },
    SubagentEnded { id: String, kind: String },
    Waits,
    Answered { text: Option<String>, busy: bool },
    Failed { error: String },
    Resumed,
    Interrupted,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Working,
    Waiting,
    Done,
    Failed,
    Cut,
}

impl State {
    pub fn over(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cut)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: u32,
    pub origin: Origin,
    pub folder: PathBuf,
    pub started_at: u64,
    pub touched_at: u64,
    pub runs: Vec<Execution>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    pub id: u32,
    #[serde(default)]
    pub backend: Backend,
    pub session: String,
    pub process: Process,
    pub headless: bool,
    pub agent: Option<String>,
    pub folder: PathBuf,
    pub branch: Option<String>,
    pub model: Option<String>,
    pub state: State,
    pub started_at: u64,
    pub changed_at: u64,
    pub ended_at: Option<u64>,
    pub error: Option<String>,
    pub tools: Vec<(String, u32)>,
    pub subagents: Vec<Subagent>,
    pub prompt: Option<String>,
    pub answer: Option<String>,
    turn: Option<State>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    pub id: String,
    pub kind: String,
    pub started_at: u64,
    pub ended_at: Option<u64>,
}

fn unannounced(backend: Backend) -> bool {
    matches!(backend, Backend::Antigravity | Backend::Opencode)
}

impl Heard {
    pub fn fitted(mut self, now: u64, clean: impl Fn(&str, usize) -> String) -> Option<Self> {
        let name = |text: &mut String| *text = clean(text, MAX_NAME_BYTES);
        let long = |path: &Path| path.as_os_str().len() > MAX_PATH_BYTES;
        if self.session.is_empty() || self.session.len() > MAX_NAME_BYTES || long(&self.folder) {
            return None;
        }
        let launcher = self.origin.as_ref().map(|origin| &origin.process);
        let mut processes = std::iter::once(&self.process).chain(launcher);
        if processes.any(|p| p.born.len() > MAX_NAME_BYTES) {
            return None;
        }
        self.at = if self.at == 0 { now } else { self.at.min(now) };
        name(&mut self.session);
        let mut unnamed = None;
        let program = self.origin.as_mut().map_or(&mut unnamed, |origin| &mut origin.program);
        for text in [program, &mut self.branch, &mut self.model, &mut self.agent] {
            text.iter_mut().for_each(name);
            text.take_if(|text| text.trim().is_empty());
        }
        match &mut self.moment {
            Moment::Asked { text } | Moment::Answered { text, .. } => {
                text.iter_mut().for_each(|text| *text = clean(text, MAX_TEXT_BYTES));
            }
            Moment::Tool { name: text } | Moment::Failed { error: text } => name(text),
            Moment::SubagentStarted { id, kind } | Moment::SubagentEnded { id, kind } => {
                name(id);
                name(kind);
            }
            Moment::Started
            | Moment::Waits
            | Moment::Resumed
            | Moment::Interrupted
            | Moment::Ended => {}
        }
        Some(self)
    }
}

impl Group {
    pub fn new(id: u32, origin: Origin, heard: &Heard) -> Self {
        Self {
            id,
            origin,
            folder: heard.folder.clone(),
            started_at: heard.at,
            touched_at: heard.at,
            runs: vec![],
        }
    }

    pub fn open(&self) -> bool {
        self.runs.iter().any(|run| !run.state.over())
    }

    pub fn state(&self) -> State {
        let any = |state| self.runs.iter().any(|run| run.state == state);
        let all = [State::Waiting, State::Working, State::Failed, State::Cut];
        all.into_iter().find(|state| any(*state)).unwrap_or(State::Done)
    }

    pub fn session(&self) -> Option<&Execution> {
        let alone = self.origin.program.is_none() && self.runs.iter().all(|run| !run.headless);
        self.runs.iter().max_by_key(|run| run.started_at).filter(|_| alone)
    }

    pub fn run(&self, id: u32) -> Option<&Execution> {
        self.runs.iter().find(|run| run.id == id)
    }

    pub fn knows(&self, heard: &Heard) -> bool {
        self.place(heard).is_some()
    }

    fn place(&self, heard: &Heard) -> Option<usize> {
        let asked = matches!(heard.moment, Moment::Asked { .. });
        let going = |run: &Execution| {
            run.backend == heard.backend
                && run.session == heard.session
                && !run.state.over()
                && (!asked || run.process == heard.process)
        };
        match &heard.origin {
            Some(origin) if heard.backend == Backend::Opencode && *origin != self.origin => {
                self.runs.iter().rposition(going)
            }
            Some(_) => self.runs.iter().position(|run| run.is(heard)),
            None => self
                .runs
                .iter()
                .rposition(|run| run.backend == heard.backend && run.session == heard.session),
        }
    }

    pub fn hear(&mut self, heard: Heard, now: u64) {
        self.touched_at = now;
        self.started_at = self.started_at.min(heard.at);
        let at = self.place(&heard).unwrap_or_else(|| {
            let id = self.runs.iter().map(|run| run.id + 1).max().unwrap_or(0);
            self.runs.push(Execution::new(id, &heard));
            self.runs.len() - 1
        });
        let (backend, session) = (heard.backend, heard.session.clone());
        let (process, at_ms) = (heard.process.clone(), heard.at);
        let asked = matches!(heard.moment, Moment::Asked { .. });
        self.runs[at].hear(heard);
        if asked && unannounced(backend) {
            let left = |run: &&mut Execution| {
                run.process == process && run.session != session && run.state == State::Waiting
            };
            self.runs.iter_mut().filter(left).for_each(|run| run.end(at_ms, false));
        }
    }

    pub fn lose(&mut self, process: &Process, now: u64) {
        for run in self.runs.iter_mut().filter(|run| run.process == *process) {
            if !run.state.over() {
                run.end(run.last_seen(now), false);
                self.touched_at = now;
            }
        }
    }

    pub fn forget(&mut self, backend: Backend) -> bool {
        let before = self.runs.len();
        self.runs.retain(|run| run.backend != backend);
        self.runs.len() < before
    }

    pub fn forget_texts(&mut self) -> bool {
        let texts = self.runs.iter_mut().flat_map(|run| [&mut run.prompt, &mut run.answer]);
        texts.filter_map(Option::take).count() > 0
    }

    pub fn batches(&self) -> Vec<Vec<usize>> {
        let mut order: Vec<usize> = (0..self.runs.len()).collect();
        order.sort_by_key(|&ix| (self.runs[ix].started_at, self.runs[ix].id));
        let mut batches: Vec<Vec<usize>> = vec![];
        let (mut first, mut soonest) = (0, 0);
        for ix in order {
            let run = &self.runs[ix];
            let end = run.ended_at.unwrap_or(u64::MAX);
            match batches.last_mut() {
                Some(batch) if run.started_at < soonest.max(first + TOGETHER_MS) => {
                    batch.push(ix);
                    soonest = soonest.min(end);
                }
                _ => {
                    batches.push(vec![ix]);
                    (first, soonest) = (run.started_at, end);
                }
            }
        }
        batches
    }
}

impl Execution {
    fn new(id: u32, heard: &Heard) -> Self {
        Self {
            id,
            backend: heard.backend,
            session: heard.session.clone(),
            process: heard.process.clone(),
            headless: heard.headless,
            agent: None,
            folder: heard.folder.clone(),
            branch: None,
            model: None,
            state: State::Working,
            started_at: heard.at,
            changed_at: 0,
            ended_at: None,
            error: None,
            tools: vec![],
            subagents: vec![],
            prompt: None,
            answer: None,
            turn: None,
        }
    }

    fn is(&self, heard: &Heard) -> bool {
        self.session == heard.session && self.process == heard.process
    }

    pub fn took(&self, now: u64) -> u64 {
        self.ended_at.unwrap_or(now).saturating_sub(self.started_at)
    }

    fn hear(&mut self, heard: Heard) {
        let Heard { at, branch, model, agent, moment, .. } = heard;
        self.started_at = self.started_at.min(at);
        self.agent = agent.or(self.agent.take());
        let fresh = at >= self.changed_at;
        let inside =
            matches!(moment, Moment::SubagentStarted { .. } | Moment::SubagentEnded { .. });
        if fresh {
            self.branch = branch.or(self.branch.take());
            if !inside {
                self.model = model.or(self.model.take());
            }
        }
        let unannounced = unannounced(self.backend);
        if unannounced && fresh && matches!(moment, Moment::Asked { .. }) {
            self.ended_at = None;
            self.state = State::Working;
        }
        let over = self.state.over();
        match moment {
            Moment::Started if fresh && over => {
                (self.ended_at, self.turn, self.error) = (None, None, None);
                self.turn_to(if self.headless { State::Working } else { State::Waiting }, at);
            }
            Moment::Started if self.changed_at == 0 && !self.headless => {
                self.turn_to(State::Waiting, at);
            }
            Moment::Started => {}
            Moment::Asked { text } => {
                self.prompt = text.or(self.prompt.take());
                if fresh && !over {
                    (self.turn, self.error) = (None, None);
                    self.turn_to(State::Working, at);
                }
            }
            Moment::Tool { name } => {
                self.count(name);
                let asking = self.state == State::Waiting && self.turn != Some(State::Done);
                let crossed = asking && at < self.changed_at + CROSSED_MS;
                if fresh && !over && !crossed {
                    self.turn_to(State::Working, at);
                }
            }
            Moment::SubagentStarted { id, kind } => self.subagent(id, kind, at, false),
            Moment::SubagentEnded { id, kind } => self.subagent(id, kind, at, true),
            Moment::Waits if fresh && !over => self.turn_to(State::Waiting, at),
            Moment::Waits => {}
            Moment::Answered { text, busy } => {
                self.answer = text.or(self.answer.take());
                if unannounced && fresh && !busy {
                    self.close_subagents(at);
                }
                if self.cut() {
                    self.state = State::Done;
                } else if fresh && !over {
                    self.turn = (!unannounced || !busy).then_some(State::Done);
                    let waits = !self.headless && !busy;
                    self.turn_to(if waits { State::Waiting } else { State::Working }, at);
                    self.settle(at, busy);
                }
            }
            Moment::Failed { error } if self.cut() => {
                (self.state, self.error) = (State::Failed, Some(error));
            }
            Moment::Failed { error } if fresh && !over => {
                (self.turn, self.error) = (Some(State::Failed), Some(error));
                self.turn_to(if self.headless { State::Working } else { State::Waiting }, at);
                self.settle(at, false);
            }
            Moment::Failed { .. } => {}
            Moment::Resumed if fresh && !over && self.turn != Some(State::Done) => {
                (self.turn, self.error) = (Some(State::Working), None);
                self.turn_to(State::Working, at);
            }
            Moment::Resumed => {}
            Moment::Interrupted if fresh && !over => {
                (self.turn, self.error) = (Some(State::Cut), None);
                self.turn_to(if self.headless { State::Working } else { State::Waiting }, at);
                self.settle(at, false);
            }
            Moment::Interrupted => {}
            Moment::Ended if fresh && !over => self.end(at, true),
            Moment::Ended => {}
        }
    }

    fn settle(&mut self, at: u64, busy: bool) {
        if self.backend == Backend::Opencode && self.headless && !busy {
            self.end(at, true);
        }
    }

    fn cut(&self) -> bool {
        self.headless && self.state == State::Cut
    }

    fn last_seen(&self, now: u64) -> u64 {
        let settled = self.backend == Backend::Antigravity && self.headless && self.turn.is_some();
        if settled { self.changed_at } else { now }
    }

    fn turn_to(&mut self, state: State, at: u64) {
        (self.state, self.changed_at) = (state, at);
    }

    fn end(&mut self, at: u64, said: bool) {
        let turn = match self.state {
            State::Waiting if !self.headless => State::Done,
            _ if self.turn == Some(State::Working) => {
                if said {
                    State::Done
                } else {
                    State::Cut
                }
            }
            _ => self.turn.unwrap_or(State::Cut),
        };
        self.turn_to(turn, at);
        self.ended_at = Some(at);
        self.close_subagents(at);
    }

    fn close_subagents(&mut self, at: u64) {
        let open = self.subagents.iter_mut().filter(|subagent| subagent.ended_at.is_none());
        open.for_each(|subagent| subagent.ended_at = Some(at.max(subagent.started_at)));
    }

    fn count(&mut self, name: String) {
        match self.tools.iter().position(|(known, _)| *known == name) {
            Some(ix) => self.tools[ix].1 = self.tools[ix].1.saturating_add(1),
            None if self.tools.len() < MAX_TOOLS => self.tools.push((name, 1)),
            None => {}
        }
        self.tools.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    }

    fn subagent(&mut self, id: String, kind: String, at: u64, ends: bool) {
        if let Some(known) = self.subagents.iter_mut().find(|known| known.id == id) {
            if known.kind.is_empty() {
                known.kind = kind;
            }
            match ends {
                true if at >= known.started_at => known.ended_at = Some(at),
                false if known.ended_at.is_some_and(|end| end < at) => known.ended_at = None,
                false => known.started_at = known.started_at.min(at),
                true => {}
            }
            return;
        }
        let own = kind.is_empty() && self.backend != Backend::Antigravity
            || self.agent.as_ref() == Some(&kind);
        if ends && own {
            return;
        }
        if self.subagents.len() >= MAX_SUBAGENTS {
            let Some(old) = self.subagents.iter().position(|s| s.ended_at.is_some()) else {
                return;
            };
            self.subagents.remove(old);
        }
        let ended_at = (ends || self.ended_at.is_some()).then_some(at);
        self.subagents.push(Subagent { id, kind, started_at: at, ended_at });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: u32) -> Process {
        Process { pid, born: "1".into() }
    }

    fn heard(session: &str, at: u64, moment: Moment) -> Heard {
        Heard {
            at,
            backend: Backend::Claude,
            session: session.into(),
            process: process(session.len() as u32),
            origin: Some(Origin { program: Some("factory.sh".into()), process: process(1) }),
            headless: true,
            folder: "/r".into(),
            branch: Some("main".into()),
            model: None,
            agent: None,
            moment,
        }
    }

    fn group() -> Group {
        let first = heard("a", 0, Moment::Started);
        Group::new(1, first.origin.clone().unwrap(), &first)
    }

    fn told(moments: Vec<(u64, Moment)>, headless: bool) -> Execution {
        let mut group = group();
        for (at, moment) in moments {
            group.hear(Heard { headless, ..heard("a", at, moment) }, at);
        }
        group.runs.remove(0)
    }

    fn answered() -> Moment {
        Moment::Answered { text: None, busy: false }
    }

    fn asked() -> Moment {
        Moment::Asked { text: None }
    }

    fn failed() -> Moment {
        Moment::Failed { error: "rate_limit".into() }
    }

    #[test]
    fn a_headless_run_ends_as_its_last_turn_did() {
        let run = told(vec![(1, Moment::Started), (2, asked()), (9, answered())], true);
        assert_eq!(run.state, State::Working, "el programa puede pedir más");
        let ends = |last: Option<Moment>| {
            let mut all = vec![(1, Moment::Started), (2, asked())];
            all.extend(last.map(|last| (5, last)));
            all.push((9, Moment::Ended));
            told(all, true)
        };
        let done = ends(Some(answered()));
        assert_eq!((done.state, done.ended_at, done.took(100)), (State::Done, Some(9), 8));
        let bad = ends(Some(failed()));
        assert_eq!((bad.state, bad.error.as_deref()), (State::Failed, Some("rate_limit")));
        assert_eq!(ends(None).state, State::Cut, "acabó sin contestar");
        let late = told(vec![(2, asked()), (5, failed()), (4, Moment::Started)], true);
        assert_eq!((late.state, late.started_at), (State::Working, 2));
        let crossed = told(vec![(2, asked()), (9, Moment::Ended), (8, failed())], true);
        assert_eq!((crossed.state, crossed.ended_at), (State::Failed, Some(9)));
    }

    #[test]
    fn what_arrives_late_does_not_bring_a_run_back() {
        let run = told(
            vec![
                (5, answered()),
                (6, Moment::Ended),
                (2, asked()),
                (3, Moment::Tool { name: "Read".into() }),
                (7, Moment::Waits),
            ],
            true,
        );
        assert_eq!((run.state, run.started_at, run.ended_at), (State::Done, 2, Some(6)));
        assert_eq!(run.tools, [("Read".to_owned(), 1)]);
    }

    #[test]
    fn a_session_in_a_terminal_waits_between_turns() {
        let states = |moments: Vec<Moment>| {
            let all = moments.into_iter().zip(1..).map(|(moment, at)| (at, moment));
            told(all.collect(), false).state
        };
        assert_eq!(states(vec![Moment::Started]), State::Waiting);
        assert_eq!(states(vec![Moment::Started, asked()]), State::Working);
        assert_eq!(states(vec![asked(), Moment::Waits]), State::Waiting);
        let tool = Moment::Tool { name: "Bash".into() };
        let later = vec![(1, asked()), (2, Moment::Waits), (2 + CROSSED_MS, tool)];
        assert_eq!(told(later, false).state, State::Working);
        assert_eq!(states(vec![asked(), answered()]), State::Waiting);
        let busy = Moment::Answered { text: None, busy: true };
        assert_eq!(states(vec![asked(), busy]), State::Working, "quedan subagentes");
        assert_eq!(states(vec![asked(), answered(), Moment::Ended]), State::Done);
        assert_eq!(states(vec![asked(), Moment::Ended]), State::Cut);
        assert_eq!(states(vec![asked(), Moment::Ended, Moment::Started]), State::Waiting);
    }

    #[test]
    fn what_each_request_to_the_model_tells_is_enough_to_know_how_it_ended() {
        let ends = |moments: Vec<Moment>, last: Moment| {
            let mut all: Vec<_> = (2..).zip(moments).collect();
            all.push((90, last));
            let run = told(all, true);
            (run.state, run.error)
        };
        let resumed = || Moment::Resumed;
        let done = (State::Done, None);
        assert_eq!(ends(vec![asked(), resumed(), answered()], Moment::Ended), done);
        assert_eq!(ends(vec![asked(), resumed()], Moment::Ended), done, "una revisión no contesta");
        assert_eq!(ends(vec![asked(), failed(), resumed(), answered()], Moment::Ended), done);
        let bad = (State::Failed, Some("rate_limit".into()));
        assert_eq!(ends(vec![asked(), resumed(), failed()], Moment::Ended), bad);
        let cut = (State::Cut, None);
        assert_eq!(ends(vec![asked(), resumed(), Moment::Interrupted], Moment::Ended), cut);
        assert_eq!(ends(vec![asked(), failed(), Moment::Interrupted], Moment::Ended), cut);
        let mut killed = group();
        killed.hear(heard("a", 1, asked()), 1);
        killed.hear(heard("a", 2, resumed()), 2);
        killed.lose(&process(1), 7);
        assert_eq!(killed.runs[0].state, State::Cut);
    }

    #[test]
    fn a_permission_is_waited_for_until_the_model_goes_on() {
        let tool = || Moment::Tool { name: "Bash".into() };
        let state = |moments| told(moments, false).state;
        let asks = vec![(1, asked()), (2, Moment::Resumed), (20, Moment::Waits), (21, tool())];
        assert_eq!(state(asks.clone()), State::Waiting, "la herramienta es la que pide permiso");
        let then = |at, moment| state([asks.clone(), vec![(at, moment)]].concat());
        assert_eq!(then(3000, Moment::Resumed), State::Working);
        assert_eq!(then(3000, tool()), State::Working);
        assert_eq!(then(3000, Moment::Interrupted), State::Waiting);
        let late = vec![(1, asked()), (5, answered()), (6, Moment::Resumed)];
        assert_eq!(state(late), State::Waiting);
    }

    #[test]
    fn a_process_that_is_gone_ends_its_runs_and_subagents() {
        let start = Moment::SubagentStarted { id: "x".into(), kind: "Explore".into() };
        let mut group = group();
        group.hear(heard("a", 1, asked()), 1);
        group.hear(heard("a", 2, start), 2);
        group.hear(heard("bb", 2, answered()), 2);
        group.lose(&process(1), 7);
        let first = &group.runs[0];
        assert_eq!((first.state, first.subagents[0].ended_at), (State::Cut, Some(7)));
        assert!(group.open());
        group.lose(&process(2), 8);
        assert_eq!((group.runs[1].state, group.open()), (State::Done, false));
        assert_eq!(group.state(), State::Cut);
    }

    #[test]
    fn subagents_can_arrive_in_any_order() {
        let start = |id: &str| Moment::SubagentStarted { id: id.into(), kind: "Plan".into() };
        let end = |id: &str, kind: &str| Moment::SubagentEnded { id: id.into(), kind: kind.into() };
        let run = told(
            vec![(5, end("a", "Plan")), (3, start("a")), (6, start("b")), (7, end("own", ""))],
            true,
        );
        let times: Vec<_> = run.subagents.iter().map(|s| (s.started_at, s.ended_at)).collect();
        assert_eq!(times, [(3, Some(5)), (6, None)]);
        let again = told(vec![(1, start("a")), (2, end("a", "Plan")), (4, start("a"))], true);
        assert_eq!(again.subagents[0].ended_at, None, "se retoma");
        let many = (1..200).map(|at| (at, start(&at.to_string()))).collect();
        assert_eq!(told(many, true).subagents.len(), MAX_SUBAGENTS);
        let tool = |at: u64| (at, Moment::Tool { name: at.to_string() });
        assert_eq!(told((1..200).map(tool).collect(), true).tools.len(), MAX_TOOLS);
    }

    fn antigravity(session: &str, at: u64, moment: Moment) -> Heard {
        let (backend, process) = (Backend::Antigravity, process(7));
        Heard { backend, process, headless: false, ..heard(session, at, moment) }
    }

    #[test]
    fn a_conversation_of_antigravity_ends_when_its_process_starts_another() {
        let mut group = group();
        for (at, session, moment) in
            [(1, "a", asked()), (2, "a", answered()), (3, "b", asked()), (4, "c", asked())]
        {
            group.hear(antigravity(session, at, moment), at);
        }
        let states = |group: &Group| group.runs.iter().map(|r| r.state).collect::<Vec<_>>();
        assert_eq!(states(&group), [State::Done, State::Working, State::Working]);
        assert_eq!(group.runs[0].ended_at, Some(3));
        group.hear(antigravity("a", 5, asked()), 5);
        assert_eq!((group.runs[0].state, group.runs[0].ended_at), (State::Working, None));
        group.hear(antigravity("b", 6, answered()), 6);
        group.lose(&process(7), 9);
        assert_eq!(states(&group), [State::Cut, State::Done, State::Cut]);
        group.hear(antigravity("a", 8, asked()), 10);
        assert_eq!(group.runs[0].state, State::Cut, "llega tarde");
    }

    #[test]
    fn a_headless_run_of_antigravity_ended_with_its_last_turn() {
        let ends = |last: Moment| {
            let mut group = group();
            for (at, moment) in [(1, asked()), (5, last)] {
                group.hear(Heard { headless: true, ..antigravity("a", at, moment) }, at);
            }
            group.lose(&process(7), 9);
            (group.runs[0].state, group.runs[0].ended_at)
        };
        assert_eq!(ends(answered()), (State::Done, Some(5)));
        assert_eq!(ends(failed()), (State::Failed, Some(5)));
        assert_eq!(ends(Moment::Answered { text: None, busy: true }), (State::Cut, Some(9)));
        assert_eq!(ends(Moment::Tool { name: "read_file".into() }), (State::Cut, Some(9)));
    }

    #[test]
    fn the_subagents_of_antigravity_get_their_kind_and_end_with_the_turn() {
        let start =
            |id: &str, kind: &str| Moment::SubagentStarted { id: id.into(), kind: kind.into() };
        let end = |id: &str| Moment::SubagentEnded { id: id.into(), kind: String::new() };
        let mut group = group();
        let idle = |busy| Moment::Answered { text: None, busy };
        for (at, moment) in [
            (1, asked()),
            (3, start("x", "")),
            (2, start("x", "reviewer")),
            (4, start("killed", "tester")),
            (5, idle(true)),
            (7, end("early")),
            (6, start("early", "")),
            (8, end("x")),
        ] {
            group.hear(antigravity("a", at, moment), at);
        }
        let seen = |group: &Group| {
            let all = group.runs[0].subagents.iter();
            all.map(|s| (s.kind.clone(), s.started_at, s.ended_at)).collect::<Vec<_>>()
        };
        let all = [("reviewer", 2, Some(8)), ("tester", 4, None), ("", 6, Some(7))];
        let mut all = all.map(|(kind, from, to)| (kind.to_owned(), from, to));
        assert_eq!((seen(&group), group.runs[0].state), (all.to_vec(), State::Working));
        group.hear(antigravity("a", 9, idle(false)), 9);
        all[1].2 = Some(9);
        assert_eq!((seen(&group), group.runs[0].state), (all.to_vec(), State::Waiting));
    }

    fn opencode(session: &str, at: u64, moment: Moment) -> Heard {
        Heard { backend: Backend::Opencode, process: process(7), ..heard(session, at, moment) }
    }

    #[test]
    fn a_headless_run_of_opencode_ends_with_its_turn_and_may_go_on() {
        let mut group = group();
        let busy = Moment::Answered { text: None, busy: true };
        let mut state = |at, moment| {
            group.hear(opencode("a", at, moment), at);
            (group.runs[0].state, group.runs[0].ended_at)
        };
        assert_eq!(state(1, asked()), (State::Working, None));
        assert_eq!(state(2, busy), (State::Working, None));
        assert_eq!(state(3, asked()), (State::Working, None));
        assert_eq!(state(4, answered()), (State::Done, Some(4)));
        assert_eq!(state(5, asked()), (State::Working, None), "le llega un resultado");
        assert_eq!(state(6, failed()), (State::Failed, Some(6)));
        assert_eq!(state(7, asked()), (State::Working, None));
        assert_eq!(state(8, Moment::Interrupted), (State::Cut, Some(8)));
        let mut killed = self::group();
        killed.hear(opencode("a", 1, asked()), 1);
        killed.lose(&process(7), 9);
        assert_eq!((killed.runs[0].state, killed.runs[0].ended_at), (State::Cut, Some(9)));
    }

    #[test]
    fn without_a_launcher_only_a_known_session_is_followed() {
        let mut group = group();
        let mine = |at, moment| Heard { headless: false, ..opencode("a", at, moment) };
        let blind = |session: &str, at, moment| Heard {
            origin: None,
            process: process(99),
            ..opencode(session, at, moment)
        };
        group.hear(mine(1, asked()), 1);
        assert!(group.knows(&blind("a", 2, answered())));
        assert!(!group.knows(&blind("b", 2, answered())));
        assert!(!group.knows(&Heard { backend: Backend::Codex, ..blind("a", 2, asked()) }));
        group.hear(blind("a", 2, answered()), 2);
        let run = &group.runs[0];
        assert_eq!((group.runs.len(), run.state), (1, State::Waiting));
        assert_eq!(run.process, process(7), "sigue siendo de su terminal");
        let other = Origin { program: None, process: process(50) };
        let again = |moment| Heard { origin: Some(other.clone()), ..mine(3, moment) };
        assert!(group.knows(&again(asked())), "sigue abierta donde estaba");
        assert!(group.knows(&Heard { process: process(8), ..again(Moment::Resumed) }));
        assert!(!group.knows(&Heard { process: process(8), ..again(asked()) }), "otro la retoma");
        group.lose(&process(7), 4);
        assert!(!group.knows(&again(asked())), "ya terminó");
    }

    #[test]
    fn a_batch_is_what_ran_at_once() {
        let mut group = group();
        let times = [
            (0, Some(190_000)),
            (200_000, Some(1_000_000)),
            (200_400, Some(200_900)),
            (201_500, Some(1_200_000)),
            (1_100_000, None),
            (1_100_050, None),
        ];
        for (ix, (from, to)) in times.into_iter().enumerate() {
            let session = "x".repeat(ix + 1);
            group.hear(heard(&session, from, asked()), from);
            if let Some(to) = to {
                group.hear(heard(&session, to, Moment::Ended), to);
            }
        }
        assert_eq!(group.batches(), [vec![0], vec![1, 2, 3], vec![4, 5]]);
    }

    #[test]
    fn what_comes_from_outside_is_bounded() {
        let cut = |text: &str, max: usize| text.chars().take(max).collect::<String>();
        let long = "x".repeat(5000);
        let text = Moment::Asked { text: Some(long.clone()) };
        let fitted = Heard { branch: Some(long.clone()), ..heard("a", u64::MAX, text) };
        let fitted = fitted.fitted(50, cut).unwrap();
        assert_eq!((fitted.at, fitted.branch.unwrap().len()), (50, MAX_NAME_BYTES));
        let Moment::Asked { text: Some(text) } = fitted.moment else { panic!() };
        assert_eq!(text.len(), MAX_TEXT_BYTES);
        assert!(heard("", 1, asked()).fitted(50, cut).is_none());
        assert!(heard(&long, 1, asked()).fitted(50, cut).is_none());
        let folder = PathBuf::from(&long);
        assert!(Heard { folder, ..heard("a", 1, asked()) }.fitted(50, cut).is_none());
    }

    #[test]
    fn what_was_kept_before_there_were_more_agents_is_of_claude() {
        let mut group = group();
        group.hear(Heard { backend: Backend::Codex, ..heard("a", 1, asked()) }, 1);
        group.hear(heard("bb", 1, asked()), 1);
        let kept = serde_json::to_string(&group).unwrap();
        let old = kept.replace(r#""backend":"codex","#, "").replace(r#""backend":"claude","#, "");
        assert!(kept != old && !old.contains("backend"));
        let read: Group = serde_json::from_str(&old).unwrap();
        assert!(read.runs.iter().all(|run| run.backend == Backend::Claude));
        assert!(group.forget(Backend::Codex) && !group.forget(Backend::Codex));
        assert_eq!(group.runs.len(), 1);
    }

    #[test]
    fn texts_can_be_forgotten() {
        let mut group = group();
        group.hear(heard("a", 1, Moment::Asked { text: Some("secreto".into()) }), 1);
        assert!(serde_json::to_string(&group).unwrap().contains("secreto"));
        assert!(group.forget_texts() && !group.forget_texts());
        assert!(!serde_json::to_string(&group).unwrap().contains("secreto"));
    }
}
