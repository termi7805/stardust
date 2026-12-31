use stardust_core::{
    Backend as Agent,
    watch::{Group, KEEP_MS, MAX_GROUPS, MAX_RUNS, Moment, Process},
};
use stardust_system::lineage;

use super::*;

pub struct Watched {
    all: BTreeMap<u32, Group>,
    next: u32,
    changed: HashSet<u32>,
    unsaved: HashSet<u32>,
    removed: Vec<u32>,
    looking: Option<Vec<Process>>,
    missing: Vec<Process>,
}

impl Watched {
    pub fn new(groups: Vec<Group>) -> Self {
        let all: BTreeMap<_, _> = groups.into_iter().map(|group| (group.id, group)).collect();
        Self {
            next: all.keys().last().map_or(1, |last| last + 1),
            all,
            changed: HashSet::new(),
            unsaved: HashSet::new(),
            removed: vec![],
            looking: None,
            missing: vec![],
        }
    }

    pub fn open(&self) -> bool {
        self.all.values().any(Group::open)
    }

    pub fn list(&self) -> Vec<&Group> {
        let mut all: Vec<_> = self.all.values().collect();
        all.sort_by_key(|group| (!group.open(), Reverse(group.touched_at)));
        all
    }

    fn touch(&mut self, id: u32) {
        self.changed.insert(id);
        self.unsaved.insert(id);
    }

    fn remove(&mut self, id: u32) {
        self.all.remove(&id);
        self.changed.remove(&id);
        self.unsaved.remove(&id);
        self.removed.push(id);
    }

    fn hear(&mut self, heard: Heard, now: u64) -> Vec<u32> {
        let known = self.all.values().rev().find(|group| group.knows(&heard));
        let id = match (known, &heard.origin) {
            (Some(group), _) => group.id,
            (None, Some(origin)) if heard.moment != Moment::Ended => {
                let same = self.all.values().find(|group| group.origin == *origin);
                same.map(|group| group.id).unwrap_or_else(|| {
                    let id = self.next;
                    self.next += 1;
                    self.all.insert(id, Group::new(id, origin.clone(), &heard));
                    id
                })
            }
            _ => return vec![],
        };
        self.all.get_mut(&id).expect("acaba de entrar").hear(heard, now);
        self.touch(id);
        self.make_room(id, now)
    }

    fn make_room(&mut self, last: u32, now: u64) -> Vec<u32> {
        let mut gone = vec![];
        loop {
            let runs: usize = self.all.values().map(|group| group.runs.len()).sum();
            let full = self.all.len() > MAX_GROUPS || runs > MAX_RUNS;
            let mut others: Vec<_> = self.all.values().filter(|group| group.id != last).collect();
            others.sort_by_key(|group| (group.open(), group.touched_at));
            let old =
                |group: &Group| !group.open() && now.saturating_sub(group.touched_at) > KEEP_MS;
            let Some(oldest) = others.first().filter(|group| full || old(group)) else { break };
            let id = oldest.id;
            self.remove(id);
            gone.push(id);
        }
        if let Some(group) = self.all.get_mut(&last) {
            while group.runs.len() > MAX_RUNS {
                let over = group.runs.iter().position(|run| run.state.over());
                group.runs.remove(over.unwrap_or(0));
            }
        }
        gone
    }

    fn forget(&mut self, of: Option<Agent>) -> Vec<u32> {
        let mut gone = vec![];
        for id in self.all.keys().copied().collect::<Vec<_>>() {
            let group = self.all.get_mut(&id).expect("sigue ahí");
            let changed = of.is_some_and(|agent| group.forget(agent));
            if of.is_none() || group.runs.is_empty() {
                self.remove(id);
                gone.push(id);
            } else if changed {
                self.touch(id);
            }
        }
        gone
    }

    fn running(&self) -> Vec<Process> {
        let runs = self.all.values().flat_map(|group| &group.runs);
        let mut all: Vec<_> =
            runs.filter(|run| !run.state.over()).map(|run| run.process.clone()).collect();
        all.sort_by(|a, b| (a.pid, &a.born).cmp(&(b.pid, &b.born)));
        all.dedup();
        all
    }

    fn read(&mut self, alive: &[bool], now: u64) -> bool {
        let looked = self.looking.take().unwrap_or_default();
        let missing = looked.into_iter().zip(alive).filter(|(_, alive)| !**alive);
        let missing: Vec<_> = missing.map(|(process, _)| process).collect();
        let before = std::mem::replace(&mut self.missing, missing.clone());
        let lost: Vec<_> = missing.into_iter().filter(|p| before.contains(p)).collect();
        for process in &lost {
            let ids: Vec<_> = self.all.keys().copied().collect();
            for id in ids {
                let group = self.all.get_mut(&id).expect("sigue ahí");
                let open =
                    |r: &stardust_core::watch::Execution| r.process == *process && !r.state.over();
                if group.runs.iter().any(open) {
                    group.lose(process, now);
                    self.touch(id);
                }
            }
        }
        !lost.is_empty()
    }
}

impl<B: Backend> Engine<B> {
    pub(super) fn hear_watched(&mut self, heard: Heard) {
        let gone = self.watched.hear(heard, now_ms());
        self.tell_gone(gone);
        self.watched_changed();
    }

    fn watched_changed(&mut self) {
        self.save_at.get_or_insert_with(|| Instant::now() + SOFT_SAVE_DELAY);
        self.notify_at.get_or_insert_with(|| Instant::now() + NOTIFY_DELAY);
    }

    fn tell_gone(&mut self, gone: Vec<u32>) {
        for group in gone {
            self.broadcast(|| ServerMessage::WatchedRemoved { group });
        }
    }

    pub(super) fn look_at_watched(&mut self) {
        let running = self.watched.running();
        if running.is_empty() || self.watched.looking.is_some() {
            return;
        }
        self.watched.looking = Some(running.clone());
        let tx = self.tx.clone();
        spawn_local(async move {
            let count = running.len();
            let alive = spawn_blocking(move || lineage::alive(&running)).await;
            let _ = tx.send(Msg::Lost(alive.unwrap_or_else(|_| vec![true; count]))).await;
        });
    }

    pub(super) fn watched_read(&mut self, alive: &[bool]) {
        if self.watched.read(alive, now_ms()) {
            self.watched_changed();
        }
    }

    pub(super) fn forget_watched(&mut self, only_texts: bool, of: Option<Agent>) {
        if only_texts {
            let ids: Vec<_> = self.watched.all.keys().copied().collect();
            for id in ids {
                if self.watched.all.get_mut(&id).is_some_and(Group::forget_texts) {
                    self.watched.touch(id);
                }
            }
        } else {
            let gone = self.watched.forget(of);
            self.tell_gone(gone);
        }
        self.watched_changed();
        self.urgent = true;
    }

    pub(super) fn tell_watched(&mut self) {
        let mut changed: Vec<_> = self.watched.changed.drain().collect();
        changed.sort_unstable();
        for id in changed {
            let Some(group) = self.watched.all.get(&id).cloned() else { continue };
            self.broadcast(|| ServerMessage::Watched { group });
        }
    }

    pub(super) fn save_watched(&mut self) {
        let Watched { all, unsaved, removed, .. } = &mut self.watched;
        if unsaved.is_empty() && removed.is_empty() {
            return;
        }
        let groups = unsaved.iter().filter_map(|id| all.get(id));
        match self.store.save_watched(groups, removed) {
            Ok(()) => {
                unsaved.clear();
                removed.clear();
            }
            Err(e) => {
                eprintln!("stardustd: {}", t!(daemon.unsaved_externals, error = explain(&e)));
                self.save_at = Some(Instant::now() + TICK);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use stardust_core::watch::{Origin, State};

    use super::*;

    fn process(pid: u32) -> Process {
        Process { pid, born: "1".into() }
    }

    fn heard(program: u32, pid: u32, moment: Moment) -> Heard {
        Heard {
            at: 1,
            backend: Agent::Claude,
            session: format!("s{pid}"),
            process: process(pid),
            origin: Some(Origin { program: Some("factory.sh".into()), process: process(program) }),
            headless: true,
            folder: "/r".into(),
            branch: None,
            model: None,
            agent: None,
            moment,
        }
    }

    #[test]
    fn runs_are_together_when_the_same_launch_started_them() {
        let mut watched = Watched::new(vec![]);
        for (program, pid) in [(1, 10), (1, 11), (2, 12), (1, 10)] {
            watched.hear(heard(program, pid, Moment::Started), 1);
        }
        let runs: Vec<_> = watched.all.values().map(|group| group.runs.len()).collect();
        assert_eq!(runs, [2, 1], "otro lanzamiento del mismo programa va aparte");
        watched.hear(heard(9, 10, Moment::Ended), 2);
        assert_eq!(watched.all.len(), 2, "sin su lanzador sigue donde estaba");
        watched.hear(heard(3, 13, Moment::Ended), 2);
        assert_eq!(watched.all.len(), 2, "de quien solo se despide no hay nada que enseñar");
    }

    #[test]
    fn a_notice_without_a_launcher_opens_nothing() {
        let mut watched = Watched::new(vec![]);
        let of = |heard| Heard { backend: Agent::Opencode, ..heard };
        let blind = |pid, moment| Heard { origin: None, ..of(heard(1, pid, moment)) };
        watched.hear(blind(10, Moment::Resumed), 1);
        assert!(watched.all.is_empty());
        watched.hear(of(heard(1, 10, Moment::Started)), 1);
        watched.hear(blind(10, Moment::Tool { name: "read".into() }), 1);
        let process = Process { pid: 99, born: "1".into() };
        watched.hear(Heard { process, ..of(heard(2, 10, Moment::Asked { text: None })) }, 1);
        watched.hear(blind(10, Moment::Tool { name: "read".into() }), 1);
        let tools: Vec<_> = watched.all.values().map(|group| group.runs[0].tools.len()).collect();
        assert_eq!(tools, [1, 1], "cuenta para el último que la abrió");
    }

    #[test]
    fn turning_an_agent_off_forgets_only_its_runs() {
        let mut watched = Watched::new(vec![]);
        let codex = |heard| Heard { backend: Agent::Codex, ..heard };
        watched.hear(heard(1, 10, Moment::Started), 1);
        watched.hear(codex(heard(1, 11, Moment::Started)), 1);
        watched.hear(codex(heard(2, 12, Moment::Started)), 1);
        assert_eq!(watched.forget(Some(Agent::Codex)), [2]);
        assert_eq!((watched.all.len(), watched.all[&1].runs.len()), (1, 1));
        assert_eq!(watched.forget(Some(Agent::Codex)), [0; 0]);
        assert_eq!(watched.forget(None), [1]);
    }

    #[test]
    fn a_dead_process_is_given_time_to_say_goodbye() {
        let mut watched = Watched::new(vec![]);
        watched.hear(heard(1, 10, Moment::Started), 1);
        watched.hear(heard(1, 11, Moment::Started), 1);
        for (alive, state) in [(false, State::Working), (true, State::Working)] {
            watched.looking = Some(watched.running());
            assert!(!watched.read(&[alive, true], 5));
            assert_eq!(watched.all[&1].runs[0].state, state);
        }
        for _ in 0..2 {
            watched.looking = Some(watched.running());
            watched.read(&[false, true], 7);
        }
        let states: Vec<_> = watched.all[&1].runs.iter().map(|r| (r.state, r.ended_at)).collect();
        assert_eq!(states, [(State::Cut, Some(7)), (State::Working, None)]);
        assert_eq!(watched.running(), [process(11)]);
    }

    #[test]
    fn there_is_a_limit_and_the_oldest_finished_go_first() {
        let mut watched = Watched::new(vec![]);
        watched.hear(heard(0, 1, Moment::Started), 1);
        for program in 1..=MAX_GROUPS as u32 {
            let pid = program + 1000;
            watched.hear(heard(program, pid, Moment::Started), u64::from(program));
            watched.hear(heard(program, pid, Moment::Ended), u64::from(program));
        }
        assert_eq!(watched.all.len(), MAX_GROUPS);
        assert!(watched.all.contains_key(&1), "el que sigue en marcha se queda");
        assert_eq!(watched.removed, [2]);
        for pid in 0..MAX_RUNS as u32 + 50 {
            watched.hear(heard(500, 5000 + pid, Moment::Started), 100);
        }
        let runs: usize = watched.all.values().map(|group| group.runs.len()).sum();
        assert_eq!(runs, MAX_RUNS);
        let late = KEEP_MS + 1000;
        let mut old = Watched::new(vec![]);
        old.hear(heard(1, 1, Moment::Started), 1);
        old.hear(heard(1, 1, Moment::Ended), 1);
        assert_eq!(old.hear(heard(2, 2, Moment::Started), late), [1]);
    }
}
