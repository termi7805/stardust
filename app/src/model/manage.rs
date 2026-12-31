use stardust_core::TaskKind;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    Open,
    Files,
    Editor,
    Terminal,
    Again,
    Review,
    Rename,
    Stop,
    Start,
    Halt,
    Archive,
    Unarchive,
    Retire,
    Discard,
    Delete,
}

impl Deed {
    pub fn asks(self) -> bool {
        matches!(self, Self::Discard | Self::Delete)
    }
}

impl Model {
    pub fn deeds(&self, id: SessionId) -> [Vec<Deed>; 3] {
        let Some(session) = self.session(id) else { return Default::default() };
        let own = self.worktree(session.worktree).is_none_or(|w| !w.in_place);
        let archive = if session.archived { Deed::Unarchive } else { Deed::Archive };
        let mut change = vec![Deed::Rename];
        if !session.status.waiting() {
            change.push(Deed::Stop);
        }
        change.push(archive);
        let project = match self.running(id) {
            Some(_) => Some(Deed::Halt),
            None => self.command(id, TaskKind::Start).map(|_| Deed::Start),
        };
        let mut end = vec![];
        if own {
            change.push(Deed::Retire);
            end.push(Deed::Discard);
        }
        end.push(Deed::Delete);
        let terminal = self.terminal_folder(Owner::Session(id)).map(|_| Deed::Terminal);
        let review = self.reviewed.then_some(Deed::Review);
        let go = [Some(Deed::Open), Some(Deed::Files), Some(Deed::Editor), terminal];
        let go = go.into_iter().chain([Some(Deed::Again), project, review]);
        [go.flatten().collect(), change, end]
    }

    pub fn allows(&self, id: SessionId, deed: Deed) -> bool {
        let Some(session) = self.session(id) else { return false };
        let worktree = self.worktree(session.worktree);
        let (online, idle) = (self.online(), session.status.waiting());
        match deed {
            Deed::Open => true,
            Deed::Files | Deed::Editor => worktree.is_some_and(|w| w.ready),
            Deed::Terminal => self.terminal_folder(Owner::Session(id)).is_some(),
            Deed::Again => worktree.is_some_and(|w| self.enters(w)),
            Deed::Review => self.reviewed && idle && worktree.is_some_and(|w| w.ready),
            Deed::Rename => online,
            Deed::Stop => online && !idle,
            Deed::Start => self.starts(id),
            Deed::Halt => self.stops(id),
            Deed::Archive => online && idle && !session.archived,
            Deed::Unarchive => online && session.archived,
            Deed::Retire => worktree.is_some_and(|w| self.retires(w)),
            Deed::Discard => worktree.is_some_and(|w| self.discards(w)),
            Deed::Delete => online && idle,
        }
    }

    pub fn closes(&self, id: SessionId, deed: Deed) -> Vec<TerminalId> {
        match deed {
            Deed::Archive | Deed::Delete => {
                self.terminals_at(Owner::Session(id)).map(|terminal| terminal.id).collect()
            }
            Deed::Retire | Deed::Discard => {
                self.session(id).map(|s| self.terminals_in(s.worktree)).unwrap_or_default()
            }
            _ => vec![],
        }
    }

    pub fn visit(&mut self, id: SessionId) {
        if self.view != View::Session(id) {
            self.open_session(id);
        }
        self.show_dock(None);
    }

    pub fn enters(&self, worktree: &Worktree) -> bool {
        self.online() && worktree.can_enter().is_ok()
    }

    pub fn retires(&self, worktree: &Worktree) -> bool {
        self.online() && worktree.ready && worktree.clone().retire().is_ok()
    }

    pub fn discards(&self, worktree: &Worktree) -> bool {
        let some = worktree.ready || worktree.keeps_work();
        self.online() && some && worktree.clone().retire().is_ok()
    }

    pub fn sharing(&self, session: &Session) -> usize {
        let shares =
            |s: &&Session| s.worktree == session.worktree && s.id != session.id && !s.archived;
        self.sessions.iter().filter(shares).count()
    }

    pub fn manage(&mut self, id: SessionId, deed: Deed) {
        let worktree = self.session(id).map(|session| session.worktree);
        let Some(worktree) = worktree.filter(|_| self.allows(id, deed)) else {
            return self.fail(live!(session.no_longer));
        };
        match deed {
            Deed::Open => self.open_session(id),
            Deed::Stop => self.interrupt(id),
            Deed::Start => self.start_task(id, TaskKind::Start),
            Deed::Halt => self.stop_task(id, TaskKind::Start),
            Deed::Archive => self.archive_session(id, true),
            Deed::Unarchive => self.archive_session(id, false),
            Deed::Retire => self.retire_worktree(worktree),
            Deed::Discard => self.discard_worktree(worktree),
            Deed::Delete => self.delete_session(id),
            Deed::Files
            | Deed::Editor
            | Deed::Terminal
            | Deed::Again
            | Deed::Review
            | Deed::Rename => {}
        }
    }

    pub fn retitle(&mut self, id: SessionId, title: String) -> bool {
        if !self.allows(id, Deed::Rename) {
            self.fail(live!(session.no_longer));
            return false;
        }
        self.rename_session(id, title)
    }

    pub fn visit_subagent(&mut self, session: SessionId, step: Id) {
        match self.session(session) {
            Some(_) => self.open_subagent(session, step),
            None => self.fail(live!(session.no_longer)),
        }
    }

    pub fn copy_subagent(&mut self, session: SessionId, step: Id) {
        if self.session(session).is_none() {
            return self.fail(live!(session.no_longer));
        }
        let asked = |p: &Pending| matches!(p, Pending::Copy { session: s, step: t } if (*s, t) == (session, &step));
        if self.pending.values().any(asked) {
            return;
        }
        let command = Command::Follow { run: session.into(), step: step.clone() };
        if let Err(e) = self.request(command, Pending::Copy { session, step }) {
            self.fail(e);
        }
    }

    pub(super) fn copy_told(&mut self, id: SessionId, step: Id, result: Result<Reply, Live>) {
        let open = self.open.as_ref().filter(|open| open.id == id);
        if !open.is_some_and(|open| open.following().any(|seen| seen == step)) {
            self.leave_step(id, step.clone());
        }
        let (transcript, offered) = match result {
            Ok(Reply::Transcript { transcript, offered, .. }) => (transcript, offered),
            Ok(_) => return self.fail(live!(link.unexpected_reply)),
            Err(e) => return self.fail(e),
        };
        let session = self.session(id);
        let listed = session.is_some_and(|s| s.subagents.iter().any(|known| known.id == step));
        let (cut, working) = (transcript.first > 0, transcript.is_working());
        let Some(text) = Talk::from(transcript).said().conversation() else {
            let agent = session.map(|session| session.engine.backend.label());
            return self.fail(match agent.filter(|_| !offered) {
                Some(agent) => live!(subagent.not_offered, agent = agent),
                None if listed => live!(subagent.silent),
                None => live!(subagent.not_kept),
            });
        };
        self.copied = Some(text);
        self.changes |= Changes::COPIED;
        self.inform(match (cut, working) {
            (true, true) => live!(subagent.copied_cut_so_far),
            (true, false) => live!(subagent.copied_cut),
            (false, true) => live!(subagent.copied_so_far),
            (false, false) => live!(subagent.copied),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use stardust_core::{ToolCall, ToolKind, WorktreeStatus};

    use super::{
        super::tests::{at_gate, own, reply, sent, session, worktree},
        *,
    };
    use crate::talk::Subagent;

    const OPEN: SessionId = SessionId(3);
    const PRESSED: SessionId = SessionId(4);

    fn send(model: &mut Model, message: ServerMessage) {
        model.receive(Incoming::Message(message));
    }

    fn put(model: &mut Model, session: &Session) {
        send(model, ServerMessage::Run(session.run().into()));
    }

    fn pressed() -> Session {
        let listed = Subagent { id: own("a"), detail: "revisa".into() };
        let subagents = vec![listed];
        Session {
            id: PRESSED,
            title: "Suma".into(),
            worktree: WorktreeId(9),
            subagents,
            ..session()
        }
    }

    fn two() -> (Model, Receiver<Vec<u8>>) {
        let (mut model, rx) = super::super::tests::model(at_gate("aaa1"));
        put(&mut model, &session());
        put(&mut model, &pressed());
        for id in [8, 9] {
            send(&mut model, ServerMessage::Worktree { worktree: worktree(id, "/r", Some("c1")) });
        }
        model.open_session(OPEN);
        sent(&rx);
        (model, rx)
    }

    fn ready(model: &Model) -> Vec<Deed> {
        let all = model.deeds(PRESSED).into_iter().flatten();
        all.filter(|deed| model.allows(PRESSED, *deed)).collect()
    }

    fn told(model: &Model) -> Option<&Live> {
        model.notice.as_ref().map(|notice| &notice.text)
    }

    #[test]
    fn what_can_be_done_depends_on_the_session() {
        use Deed::*;
        let (mut model, _rx) = two();
        assert_eq!(
            ready(&model),
            [Open, Files, Editor, Terminal, Again, Rename, Archive, Retire, Discard, Delete]
        );

        put(&mut model, &Session { archived: true, ..pressed() });
        let shown = model.deeds(PRESSED).concat();
        assert!(shown.contains(&Unarchive) && !shown.contains(&Archive));
        assert!(model.allows(PRESSED, Unarchive) && !model.allows(PRESSED, Archive));

        put(&mut model, &Session { status: SessionStatus::Working, ..pressed() });
        let busy = Worktree { status: WorktreeStatus::Busy, ..worktree(9, "/r", Some("c1")) };
        send(&mut model, ServerMessage::Worktree { worktree: busy });
        assert_eq!(ready(&model), [Open, Files, Editor, Terminal, Again, Rename, Stop]);
        assert!(model.deeds(PRESSED).concat().contains(&Delete), "se ve, pero apagada");

        put(&mut model, &pressed());
        assert!(!model.deeds(PRESSED).concat().contains(&Stop));
        let gone = Worktree { ready: false, ..worktree(9, "/r", None) };
        send(&mut model, ServerMessage::Worktree { worktree: gone });
        assert_eq!(ready(&model), [Open, Again, Rename, Archive, Delete]);

        let here = Worktree { in_place: true, ..worktree(9, "/r", None) };
        send(&mut model, ServerMessage::Worktree { worktree: here });
        let shown = model.deeds(PRESSED).concat();
        assert!(!shown.contains(&Retire) && !shown.contains(&Discard), "no tiene uno propio");

        model.receive(Incoming::Status(Status::Offline("corte".into())));
        assert_eq!(ready(&model), [Open, Files, Editor, Terminal]);
    }

    #[test]
    fn orders_go_to_the_pressed_session_and_not_to_the_open_one() {
        let run = RunId::from(PRESSED);
        let (mut model, rx) = two();
        let mut order = |deed| {
            model.manage(PRESSED, deed);
            assert_eq!(model.view, View::Session(OPEN));
            assert_eq!(model.open.as_ref().unwrap().id, OPEN);
            let mut asked = sent(&rx);
            assert_eq!(asked.len(), 1, "{deed:?}");
            asked.remove(0).command
        };
        let archived = order(Deed::Archive);
        assert!(matches!(archived, Command::Archive { run: r, archived: true } if r == run));
        assert!(matches!(order(Deed::Delete), Command::Delete { run: r } if r == run));
        let place = WorktreeId(9);
        let retired = order(Deed::Retire);
        assert!(matches!(retired, Command::RetireWorktree { worktree } if worktree == place));
        let discarded = order(Deed::Discard);
        assert!(matches!(discarded, Command::DiscardWorktree { worktree } if worktree == place));

        assert!(model.retitle(PRESSED, "Otro".into()));
        assert!(matches!(&sent(&rx)[0].command,
            Command::Rename { run: r, title } if *r == run && title == "Otro"));

        put(&mut model, &Session { status: SessionStatus::Working, ..pressed() });
        model.manage(PRESSED, Deed::Stop);
        assert!(matches!(&sent(&rx)[0].command,
            Command::Order { run: r, order: Order::Interrupt { .. } } if *r == run));
        model.manage(PRESSED, Deed::Open);
        assert_eq!(model.view, View::Session(PRESSED));
    }

    #[test]
    fn an_option_that_is_no_longer_valid_does_nothing_and_says_so() {
        let (mut model, rx) = two();
        put(&mut model, &Session { status: SessionStatus::Working, ..pressed() });
        for deed in [Deed::Archive, Deed::Delete] {
            model.manage(PRESSED, deed);
            assert_eq!(told(&model), Some(&live!(session.no_longer)));
            model.dismiss_notice();
        }
        send(&mut model, ServerMessage::RunRemoved { run: PRESSED.into() });
        assert!(model.deeds(PRESSED).concat().is_empty());
        for deed in [Deed::Open, Deed::Retire, Deed::Discard, Deed::Delete, Deed::Stop] {
            model.manage(PRESSED, deed);
            assert_eq!(told(&model), Some(&live!(session.no_longer)));
            model.dismiss_notice();
        }
        assert!(!model.retitle(PRESSED, "x".into()));
        model.visit_subagent(PRESSED, own("a"));
        model.copy_subagent(PRESSED, own("a"));
        assert!(sent(&rx).is_empty());
        assert_eq!(model.view, View::Session(OPEN));
    }

    fn transcript(entries: &[&str], ends: bool) -> Transcript {
        let mut talk = Transcript::default();
        talk.write(talk.starting(1)).unwrap();
        let person = Content::Person { text: "Revisa".into(), files: vec![] };
        let tool = ToolCall { kind: ToolKind::Run, tool: "Bash".into(), ..ToolCall::default() };
        if !entries.is_empty() {
            talk.write(talk.adding(person)).unwrap();
        }
        for (ix, text) in entries.iter().enumerate() {
            for write in talk.saying(text) {
                talk.write(write).unwrap();
            }
            talk.write(talk.calling(&format!("t{ix}"), tool.clone())).unwrap();
        }
        if ends {
            talk.write(talk.finishing(Outcome::Done, None, 2).unwrap()).unwrap();
        }
        talk
    }

    #[test]
    fn a_subagent_is_copied_whole_without_opening_it() {
        let (mut model, rx) = two();
        let mut copy = |transcript: Transcript, offered| {
            model.copy_subagent(PRESSED, own("a"));
            model.copy_subagent(PRESSED, own("a"));
            let asked = sent(&rx);
            assert_eq!(asked.len(), 1, "solo se pide una vez");
            assert!(matches!(&asked[0].command,
                Command::Follow { run, step } if *run == PRESSED.into() && *step == own("a")));
            assert_eq!(model.copied, None, "nada hasta tenerla entera");
            reply(
                &mut model,
                asked[0].id,
                Ok(Reply::Transcript { attempt: 1, transcript, offered }),
            );
            let left = sent(&rx);
            assert!(matches!(&left[..], [request]
                if matches!(&request.command, Command::Leave { step, .. } if *step == own("a"))));
            assert_eq!(model.view, View::Session(OPEN));
            let notice = model.notice.take().unwrap();
            (model.copied.take(), notice.error, notice.text)
        };
        let whole = Some("Revisa\n\n**Miro**\n\nFin.".to_owned());
        let said = ["**Miro**", "Fin."];
        let copied = copy(transcript(&said, true), true);
        assert_eq!(copied, (whole.clone(), false, live!(subagent.copied)));
        let copied = copy(transcript(&said, false), true);
        assert_eq!(copied, (whole.clone(), false, live!(subagent.copied_so_far)));
        let cut = Transcript { first: 5, ..transcript(&said, true) };
        assert_eq!(copy(cut, true), (whole, false, live!(subagent.copied_cut)));
        let silent = copy(Transcript::default(), true);
        assert_eq!(silent, (None, true, live!(subagent.silent)));
        let (none, error, _) = copy(Transcript::default(), false);
        assert_eq!((none, error), (None, true));
    }

    #[test]
    fn copying_what_is_being_seen_keeps_following_it_and_a_cut_is_told() {
        let (mut model, rx) = two();
        model.open_subagent(PRESSED, own("a"));
        sent(&rx);
        model.copy_subagent(PRESSED, own("a"));
        let asked = sent(&rx);
        let transcript = transcript(&["x"], true);
        reply(
            &mut model,
            asked[0].id,
            Ok(Reply::Transcript { attempt: 1, transcript, offered: true }),
        );
        assert!(sent(&rx).is_empty() && model.copied.is_some());

        model.notice = None;
        model.copy_subagent(PRESSED, own("a"));
        model.receive(Incoming::Status(Status::Offline("corte".into())));
        assert_eq!(told(&model), Some(&live!(link.dropped)));
    }
}
