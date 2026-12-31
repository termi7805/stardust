use std::path::Path;

use stardust_core::watch::Execution;

use super::*;
use crate::text::{clock, short_path};

impl Model {
    pub fn watched(&self, id: u32) -> Option<&Group> {
        self.watched.iter().find(|group| group.id == id)
    }

    pub fn watched_shown(&self) -> Option<&Group> {
        let View::Watched(id) = self.view else { return None };
        self.watched(id)
    }

    pub fn watched_run(&self) -> Option<&Execution> {
        self.watched_shown()?.run(self.chosen_run?)
    }

    pub fn open_watched(&mut self, id: u32, run: Option<u32>) {
        self.show(View::Watched(id));
        self.chosen_run = run;
    }

    pub fn choose_watched(&mut self, run: Option<u32>) {
        self.chosen_run = run;
        self.changes |= Changes::VIEW;
    }

    pub fn fold_watched(&mut self, batch: u32) {
        let View::Watched(id) = self.view else { return };
        if !self.unfolded.remove(&(id, batch)) {
            self.unfolded.insert((id, batch));
        }
        self.changes |= Changes::VIEW;
    }

    pub fn watched_unfolded(&self, id: u32, batch: u32) -> bool {
        self.unfolded.contains(&(id, batch))
    }

    pub(super) fn watched_read(&mut self, groups: Vec<Group>) {
        self.watched = groups;
        let texts = |group: &Group| {
            group.runs.iter().any(|run| run.prompt.is_some() || run.answer.is_some())
        };
        if !self.watch_texts && self.watched.iter().any(texts) {
            self.forget_watched(true, None);
        }
        self.leave_watched();
        self.changes |= Changes::SESSIONS;
    }

    pub(super) fn put_watched(&mut self, group: Group) {
        match self.watched.iter_mut().find(|known| known.id == group.id) {
            Some(known) => *known = group,
            None => self.watched.push(group),
        }
        self.changes |= Changes::SESSIONS;
        if matches!(self.view, View::Watched(_)) {
            self.changes |= Changes::JOBS;
        }
    }

    pub(super) fn watched_gone(&mut self, id: u32) {
        self.watched.retain(|group| group.id != id);
        self.unfolded.retain(|(of, _)| *of != id);
        self.changes |= Changes::SESSIONS;
        self.leave_watched();
    }

    fn leave_watched(&mut self) {
        if let View::Watched(id) = self.view
            && self.watched(id).is_none()
        {
            self.show(View::Home);
        }
    }

    pub fn forget_watched(&mut self, only_texts: bool, backend: Option<Backend>) {
        if let Err(e) = self.request(Command::ForgetWatched { only_texts, backend }, Pending::Quiet)
        {
            self.fail(e);
        }
    }
}

pub fn hour(at: u64) -> String {
    let mut clock = clock(at);
    clock.truncate(5);
    clock
}

pub fn folder_name(folder: &Path) -> String {
    match folder.file_name() {
        Some(name) => clean(&name.to_string_lossy(), NAME_CHARS),
        None => clean(&short_path(folder), LINE_CHARS),
    }
}

pub fn short_branch(run: &Execution) -> String {
    match run.branch.as_deref().and_then(|branch| branch.rsplit('/').next()) {
        Some(branch) => clean(branch, NAME_CHARS),
        None => folder_name(&run.folder),
    }
}

pub fn watched_name(run: &Execution) -> String {
    run.agent.as_ref().map_or_else(|| short_branch(run), |agent| clean(agent, NAME_CHARS))
}

pub fn watched_title(run: &Execution) -> String {
    match &run.agent {
        Some(agent) => format!("{} · {}", clean(agent, NAME_CHARS), short_branch(run)),
        None => short_branch(run),
    }
}

pub fn watched_program(group: &Group) -> String {
    match &group.origin.program {
        Some(program) => clean(program, NAME_CHARS),
        None => stardust_texts::t!(watched.terminal).to_owned(),
    }
}

#[cfg(test)]
pub fn watched_sample(batches: &[(usize, usize)]) -> Group {
    use stardust_core::watch::{Heard, Moment, Origin, Process};
    let process = |pid| Process { pid, born: "1".into() };
    let launcher = Origin { program: Some("factory.sh".into()), process: process(1) };
    let heard = |pid: u32, at, moment| Heard {
        at,
        backend: Backend::Claude,
        session: format!("s{pid}"),
        process: process(pid),
        origin: Some(launcher.clone()),
        headless: true,
        folder: "/r/shop".into(),
        branch: Some(format!("feat/n{pid}")),
        model: Some("claude-opus-5-6".into()),
        agent: Some("reviewer".into()),
        moment,
    };
    let mut group = Group::new(1, launcher.clone(), &heard(2, 1000, Moment::Started));
    let mut pid = 2;
    for (batch, (open, done)) in batches.iter().enumerate() {
        let at = 1000 + batch as u64 * 100_000;
        for ix in 0..open + done {
            group.hear(heard(pid, at, Moment::Started), at);
            let moments = match ix < *done {
                true => vec![Moment::Answered { text: None, busy: false }, Moment::Ended],
                false if batch + 1 < batches.len() => vec![Moment::Ended],
                false => vec![],
            };
            for moment in moments {
                group.hear(heard(pid, at + 50_000, moment), at);
            }
            pid += 1;
        }
    }
    group
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{at_gate, model, sent},
        *,
    };

    fn put(model: &mut Model, group: Group) {
        model.receive(Incoming::Message(ServerMessage::Watched { group }));
    }

    #[test]
    fn a_group_is_followed_while_it_exists() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let pending = model.pending();
        put(&mut model, watched_sample(&[(1, 0)]));
        put(&mut model, watched_sample(&[(2, 1)]));
        assert_eq!((model.watched.len(), model.pending()), (1, pending), "solo se mira");
        model.open_watched(1, Some(2));
        assert_eq!(model.watched_run().map(|run| run.id), Some(2));
        model.show(View::Home);
        model.open_watched(1, None);
        assert!(model.watched_run().is_none());
        model.fold_watched(0);
        assert!(model.watched_unfolded(1, 0));
        model.receive(Incoming::Message(ServerMessage::WatchedRemoved { group: 1 }));
        assert!(model.view == View::Home && !model.watched_unfolded(1, 0));
    }

    #[test]
    fn texts_left_behind_are_forgotten_on_connecting() {
        let (mut model, rx) = model(at_gate("aaa1"));
        sent(&rx);
        let asks = |rx| {
            let asked = |r: &stardust_core::protocol::Request| {
                matches!(r.command, Command::ForgetWatched { .. })
            };
            sent(rx).iter().filter(|r| asked(r)).count()
        };
        let mut group = watched_sample(&[(1, 0)]);
        model.watched_read(vec![group.clone()]);
        assert_eq!(asks(&rx), 0);
        group.runs[0].prompt = Some("secreto".into());
        model.watched_read(vec![group.clone()]);
        assert_eq!(asks(&rx), 1);
        model.watch_texts = true;
        model.watched_read(vec![group]);
        assert_eq!(asks(&rx), 0);
    }

    #[test]
    fn a_run_is_named_by_its_agent_its_branch_or_its_folder() {
        let mut run = watched_sample(&[(1, 0)]).runs.remove(0);
        assert_eq!(
            (watched_name(&run), watched_title(&run)),
            ("reviewer".into(), "reviewer · n2".into())
        );
        run.agent = None;
        assert_eq!(watched_title(&run), "n2");
        run.branch = None;
        assert_eq!(watched_name(&run), "shop");
    }
}
