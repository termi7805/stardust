use stardust_core::run::{Ask, Need, Status as Phase, Step};

use super::*;

pub struct Outside {
    pub run: u32,
    pub step: Id,
    pub attempt: u32,
    pub talk: Option<Talk>,
}

pub type Decision = (u32, Id, Id);

impl Model {
    pub fn external(&self, id: u32) -> Option<&Run> {
        self.externals.iter().find(|run| run.id() == RunId::External(id))
    }

    pub fn external_shown(&self) -> Option<(u32, &Run)> {
        let View::External(id) = self.view else { return None };
        Some((id, self.external(id)?))
    }

    pub fn external_step(&self) -> Option<&Step> {
        let (_, run) = self.external_shown()?;
        let chosen = self.chosen_step.as_ref().and_then(|step| run.step(step));
        let waiting = || run.needs().next().map(|(step, _)| step);
        let working = || run.steps().iter().find(|step| step.status() == Phase::Working);
        let last = || run.steps().iter().rfind(|step| step.current().is_some());
        chosen.or_else(waiting).or_else(working).or_else(last).or(run.steps().first())
    }

    pub fn outside(&self) -> Option<&Outside> {
        let (id, _) = self.external_shown()?;
        let step = self.external_step()?;
        self.outside.as_ref().filter(|outside| outside.run == id && outside.step == step.info.id)
    }

    pub fn decided(&self, decision: &Decision) -> bool {
        self.decided.contains(decision)
    }

    pub fn external_needs(&self) -> impl Iterator<Item = (u32, &Run, &Step, &Need)> {
        self.externals.iter().flat_map(move |run| {
            let RunId::External(id) = run.id() else { unreachable!("solo se guardan externas") };
            let can = self.can(run.id());
            let needs = run.needs().filter(move |(step, need)| {
                let able = match need.ask {
                    Ask::Questions { .. } => can.answer,
                    Ask::Approve { .. } => can.approve,
                    Ask::Permission { .. } => can.decide,
                };
                able && !self.decided(&(id, step.info.id.clone(), need.id.clone()))
            });
            needs.map(move |(step, need)| (id, run, step, need))
        })
    }

    pub fn open_external(&mut self, id: u32) {
        self.chosen_step = None;
        self.show(View::External(id));
        self.changes |= Changes::TALK;
    }

    pub fn choose_external_step(&mut self, step: Id) {
        self.chosen_step = Some(step);
        self.tab = Tab::Talk;
        self.changes |= Changes::VIEW | Changes::TALK;
        self.follow_external();
    }

    pub(super) fn follow_external(&mut self) {
        let started = self.external_step().filter(|_| self.online()).and_then(|step| {
            let View::External(id) = self.view else { return None };
            Some((id, step.info.id.clone(), step.current()?.number))
        });
        let old = self.outside.as_ref().map(|old| (old.run, old.step.clone(), old.attempt));
        if old == started {
            return;
        }
        self.outside = None;
        self.changes |= Changes::TALK;
        let left =
            old.filter(|old| started.as_ref().is_none_or(|new| (new.0, &new.1) != (old.0, &old.1)));
        if let Some((run, step, _)) = left.filter(|(run, ..)| self.external(*run).is_some())
            && self.online()
        {
            let _ =
                self.request(Command::Leave { run: RunId::External(run), step }, Pending::Quiet);
        }
        let Some((run, step, attempt)) = started else { return };
        let command = Command::Follow { run: RunId::External(run), step: step.clone() };
        match self.request(command, Pending::Outside { run, step: step.clone(), attempt }) {
            Ok(()) => self.outside = Some(Outside { run, step, attempt, talk: None }),
            Err(e) => self.fail(e),
        }
    }

    pub(super) fn external_told(
        &mut self,
        (run, step, attempt): (u32, Id, u32),
        result: Result<Reply, Live>,
    ) {
        let here = |o: &&mut Outside| (o.run, &o.step, o.attempt) == (run, &step, attempt);
        let Some(outside) = self.outside.as_mut().filter(here) else { return };
        match result {
            Ok(Reply::Transcript { attempt: now, transcript, .. }) if now == attempt => {
                outside.talk = Some(transcript.into());
                self.changes |= Changes::TALK;
            }
            Ok(_) => {}
            Err(e) => self.fail(e),
        }
    }

    pub(super) fn external_writes(&mut self, run: u32, step: Id, attempt: u32, writes: Vec<Write>) {
        let here = |o: &&mut Outside| (o.run, &o.step, o.attempt) == (run, &step, attempt);
        let Some(outside) = self.outside.as_mut().filter(here) else { return };
        let Some(talk) = &mut outside.talk else { return };
        self.changes |= Changes::TALK;
        if writes.into_iter().any(|write| talk.write(write).is_err()) {
            self.outside = None;
            self.follow_external();
        }
    }

    pub(super) fn put_external(&mut self, id: u32, run: Run) {
        let asks = |run: &Run| -> Vec<_> {
            run.needs().map(|(step, need)| (step.info.id.clone(), need.id.clone())).collect()
        };
        let open = asks(&run);
        self.decided.retain(|(of, step, need)| {
            *of != id || (run.connected() && open.contains(&(step.clone(), need.clone())))
        });
        let known = self.externals.iter().position(|old| old.id() == run.id());
        let before = known.map(|ix| asks(&self.externals[ix])).unwrap_or_default();
        if run.connected() && open.iter().any(|ask| !before.contains(ask)) {
            let title = external_title(&run);
            self.alert(Target::External(id), &title, Reason::Decide);
        }
        match known {
            Some(ix) => self.externals[ix] = run,
            None => self.externals.push(run),
        }
        self.changes |= Changes::SESSIONS | Changes::JOBS;
        self.follow_external();
    }

    pub(super) fn externals_read(&mut self, runs: Vec<Run>) {
        self.externals = runs;
        (self.outside, self.decided) = (None, vec![]);
        if let View::External(id) = self.view
            && self.external(id).is_none()
        {
            self.show(View::Home);
        }
        self.follow_external();
    }

    pub(super) fn external_gone(&mut self, id: u32) {
        self.externals.retain(|run| run.id() != RunId::External(id));
        self.decided.retain(|(of, ..)| *of != id);
        self.changes |= Changes::SESSIONS | Changes::JOBS;
        if self.view == View::External(id) {
            self.show(View::Home);
        }
    }

    pub fn say_outside(&mut self, id: u32, step: Id, text: String) -> bool {
        let order = Order::Say { step: step.clone(), text: text.clone(), files: vec![] };
        self.tell_outside(id, order, Pending::SayOutside { run: id, step, text })
    }

    pub fn decide_outside(&mut self, decision: Decision, order: Order) -> bool {
        if self.decided(&decision) {
            return false;
        }
        let sent = self.tell_outside(decision.0, order, Pending::Decide(decision.clone()));
        if sent {
            self.decided.push(decision);
        }
        sent
    }

    pub fn ask_outside(&mut self, id: u32, order: Order) -> bool {
        self.tell_outside(id, order, Pending::Action(live!(external.asked)))
    }

    fn tell_outside(&mut self, id: u32, order: Order, pending: Pending) -> bool {
        let sent = self.request(Command::Order { run: RunId::External(id), order }, pending);
        self.changes |= Changes::SESSIONS;
        sent.map_err(|e| self.fail(e)).is_ok()
    }

    pub fn remove_external(&mut self, id: u32) {
        self.action(Command::Delete { run: RunId::External(id) }, live!(external.removed));
    }
}

pub fn program(run: &Run) -> String {
    clean(run.program().unwrap_or_default(), NAME_CHARS)
}

fn external_title(run: &Run) -> String {
    let title = clean(run.title(), NAME_CHARS);
    stardust_texts::t!(external.alert, program = program(run), title = title)
}

#[cfg(test)]
mod tests {
    use stardust_core::run::{Report, StepInfo, StepKind};

    use super::{
        super::tests::{at_gate, model, reply, sent},
        *,
    };

    const ID: u32 = 7;
    const ALL: Abilities = Abilities {
        say: true,
        interrupt: true,
        answer: true,
        approve: true,
        decide: true,
        retry: true,
        cancel: true,
    };

    fn json(command: &Command) -> String {
        serde_json::to_string(command).unwrap()
    }

    fn id(id: &str) -> Id {
        id.try_into().unwrap()
    }

    fn run(can: Abilities) -> Run {
        let program = Some("ci".to_owned());
        let mut run = Run::new(RunId::External(ID), program, "Pruebas".into(), can, 1).unwrap();
        for name in ["a", "b"] {
            let step = StepInfo {
                id: id(name),
                parent: None,
                name: name.into(),
                kind: StepKind::Agent,
                engine: None,
                worktree: None,
            };
            run.apply(Report::Step { step }).unwrap();
        }
        run.apply(Report::Started { step: id("a"), attempt: 1, at: 1 }).unwrap();
        run
    }

    fn asking(can: Abilities) -> Run {
        let mut run = run(can);
        let need = Need { id: id("p"), at: 1, ask: Ask::Approve { commit: None }, settled: false };
        run.apply(Report::Need { step: id("a"), attempt: 1, need }).unwrap();
        run
    }

    fn update(model: &mut Model, run: &Run) {
        model.receive(Incoming::Message(ServerMessage::Run(run.clone().into())));
    }

    #[test]
    fn only_what_the_program_admits_is_asked_of_the_person() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        let before = model.pending();
        update(&mut model, &asking(Abilities::default()));
        assert_eq!(model.pending(), before);
        update(&mut model, &asking(ALL));
        assert_eq!(model.pending(), before + 1);
        let mut gone = asking(ALL);
        gone.apply(Report::Disconnected).unwrap();
        update(&mut model, &gone);
        assert_eq!(model.pending(), before, "sin conexión no hay a quién contestar");
        assert_eq!(model.can(RunId::External(ID)), Abilities::default());
    }

    #[test]
    fn a_notice_says_which_program_asks() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        update(&mut model, &run(ALL));
        assert!(model.alerts.is_empty());
        update(&mut model, &asking(ALL));
        update(&mut model, &asking(ALL));
        let [alert] = &model.alerts[..] else { panic!("un solo aviso") };
        assert_eq!((alert.target, alert.reason), (Target::External(ID), Reason::Decide));
        assert!(alert.title.contains("ci") && alert.title.contains("Pruebas"));
    }

    #[test]
    fn a_decision_goes_out_once() {
        let (mut model, rx) = model(at_gate("aaa1"));
        update(&mut model, &asking(ALL));
        sent(&rx);
        let order = || Order::Approve { step: id("a"), need: id("p"), commit: None };
        let decision = || (ID, id("a"), id("p"));
        assert!(model.decide_outside(decision(), order()));
        assert!(!model.decide_outside(decision(), order()));
        let [request] = &sent(&rx)[..] else { panic!("una sola orden") };
        let run = RunId::External(ID);
        assert_eq!(json(&request.command), json(&Command::Order { run, order: order() }));
        reply(&mut model, request.id, Ok(Reply::Done));
        assert!(model.decided(&decision()), "hasta que el programa lo cuente");
        reply(&mut model, request.id, Ok(Reply::Done));
        let mut back = asking(ALL);
        back.apply(Report::Disconnected).unwrap();
        update(&mut model, &back);
        update(&mut model, &asking(ALL));
        assert!(!model.decided(&decision()), "al volver se puede repetir");
        model.decide_outside(decision(), order());
        let again = sent(&rx).pop().unwrap().id;
        reply(&mut model, again, Err(Failure::other("no")));
        assert!(!model.decided(&decision()));
    }

    #[test]
    fn the_talk_follows_the_step_and_its_attempts() {
        let (mut model, rx) = model(at_gate("aaa1"));
        let mut now = run(ALL);
        update(&mut model, &now);
        sent(&rx);
        model.open_external(ID);
        let of = RunId::External(ID);
        let follow = |step: &str| json(&Command::Follow { run: of, step: id(step) });
        let leave = |step: &str| json(&Command::Leave { run: of, step: id(step) });
        let commands =
            || sent(&rx).into_iter().map(|r| (r.id, json(&r.command))).collect::<Vec<_>>();
        let asked = commands();
        let first = asked.iter().find(|(_, c)| *c == follow("a")).unwrap().0;
        let told = |attempt| Reply::Transcript {
            attempt,
            transcript: Transcript::default(),
            offered: true,
        };
        reply(&mut model, first, Ok(told(1)));
        let written = |attempt| ServerMessage::Writes {
            run: of,
            step: id("a"),
            attempt,
            writes: Transcript::default().saying("hola"),
        };
        model.receive(Incoming::Message(written(2)));
        model.receive(Incoming::Message(written(1)));
        let said = |model: &Model| {
            let talk = model.outside().and_then(|outside| outside.talk.as_ref());
            talk.map(|talk| talk.said().entries.len())
        };
        assert_eq!(said(&model), Some(1));

        let (error, result) = (None, String::new());
        let outcome = Outcome::Done;
        now.apply(Report::Ended { step: id("a"), attempt: 1, at: 2, outcome, error, result })
            .unwrap();
        now.apply(Report::Started { step: id("a"), attempt: 2, at: 3 }).unwrap();
        update(&mut model, &now);
        assert_eq!(said(&model), None);
        assert!(commands().iter().any(|(_, command)| *command == follow("a")));

        now.apply(Report::Started { step: id("b"), attempt: 1, at: 3 }).unwrap();
        update(&mut model, &now);
        model.choose_external_step(id("b"));
        let asked: Vec<_> = commands().into_iter().map(|(_, command)| command).collect();
        assert_eq!(asked, [leave("a"), follow("b")]);
        model.show(View::Home);
        let asked: Vec<_> = commands().into_iter().map(|(_, command)| command).collect();
        assert_eq!(asked, [leave("b")]);
    }

    #[test]
    fn a_removed_run_closes_its_page() {
        let (mut model, _rx) = model(at_gate("aaa1"));
        update(&mut model, &run(ALL));
        model.open_external(ID);
        model.receive(Incoming::Message(ServerMessage::RunRemoved { run: RunId::External(ID) }));
        assert!(model.externals.is_empty() && model.view == View::Home);
    }
}
