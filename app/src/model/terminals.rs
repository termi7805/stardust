use std::path::PathBuf;

use super::*;

pub const MOST: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TerminalId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Owner {
    Session(SessionId),
    Project(ProjectId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub id: TerminalId,
    pub owner: Owner,
    pub number: u32,
    used: u32,
}

#[derive(Default)]
pub struct Terminals {
    all: Vec<Terminal>,
    next: u32,
    clock: u32,
    resting: Vec<Owner>,
}

impl Terminals {
    pub fn rest(&mut self, owner: Option<Owner>) {
        self.resting.extend(owner.filter(|owner| !self.resting.contains(owner)));
    }

    pub fn rests(&self, owner: Option<Owner>) -> bool {
        owner.is_some_and(|owner| self.resting.contains(&owner))
    }
}

impl Model {
    pub fn owner_here(&self) -> Option<Owner> {
        let owner = match self.view {
            View::Session(id) => Owner::Session(id),
            View::Project(id) => Owner::Project(id),
            _ => return None,
        };
        self.terminal_folder(owner).map(|_| owner)
    }

    pub fn terminal_folder(&self, owner: Owner) -> Option<PathBuf> {
        let path = match owner {
            Owner::Session(id) => {
                let session = self.session(id).filter(|session| !session.archived)?;
                &self.worktree(session.worktree).filter(|worktree| worktree.ready)?.path
            }
            Owner::Project(id) => &self.project(id)?.repo,
        };
        Some(path.clone())
    }

    pub fn terminals(&self) -> &[Terminal] {
        &self.terminals.all
    }

    pub fn terminals_at(&self, owner: Owner) -> impl Iterator<Item = &Terminal> {
        self.terminals.all.iter().filter(move |terminal| terminal.owner == owner)
    }

    pub fn terminals_here(&self) -> impl Iterator<Item = &Terminal> {
        self.owner_here().into_iter().flat_map(|owner| self.terminals_at(owner))
    }

    pub fn terminals_in(&self, worktree: WorktreeId) -> Vec<TerminalId> {
        let sessions = self.sessions.iter().filter(|session| session.worktree == worktree);
        let places = sessions.map(|session| Owner::Session(session.id));
        places.flat_map(|owner| self.terminals_at(owner)).map(|terminal| terminal.id).collect()
    }

    pub fn latest_terminal(&self) -> Option<TerminalId> {
        self.terminals_here().max_by_key(|terminal| terminal.used).map(|terminal| terminal.id)
    }

    pub(super) fn used_terminal(&mut self, id: TerminalId) {
        self.terminals.clock += 1;
        let now = self.terminals.clock;
        if let Some(terminal) = self.terminals.all.iter_mut().find(|t| t.id == id) {
            terminal.used = now;
            let owner = terminal.owner;
            self.terminals.resting.retain(|resting| *resting != owner);
        }
    }

    pub fn open_terminal(&mut self) -> Option<TerminalId> {
        let Some(owner) = self.owner_here() else {
            self.inform(live!(terminal.no_place));
            return None;
        };
        let numbers: Vec<_> = self.terminals_at(owner).map(|terminal| terminal.number).collect();
        if numbers.len() >= MOST {
            self.inform(live!(terminal.no_more));
            return None;
        }
        let number = (1..).find(|n| !numbers.contains(n))?;
        self.terminals.next += 1;
        let id = TerminalId(self.terminals.next);
        self.terminals.all.push(Terminal { id, owner, number, used: 0 });
        self.show_dock(Some(DockTab::Terminal(id)));
        Some(id)
    }

    pub fn close_terminal(&mut self, id: TerminalId) {
        let shown = self.dock() == Some(DockTab::Terminal(id));
        self.terminals.all.retain(|terminal| terminal.id != id);
        if shown && self.latest_terminal().is_none() {
            self.show_dock(None);
        }
        self.changes |= Changes::DOCK;
    }

    pub(super) fn drop_terminals(&mut self) {
        let lost = |terminal: &&Terminal| self.terminal_folder(terminal.owner).is_none();
        let lost: Vec<_> = self.terminals.all.iter().filter(lost).map(|t| t.id).collect();
        lost.into_iter().for_each(|id| self.close_terminal(id));
    }

    pub fn next_terminal(&mut self, by: isize) {
        let Some(DockTab::Terminal(id)) = self.dock() else { return };
        let here: Vec<_> = self.terminals_here().map(|terminal| terminal.id).collect();
        let Some(at) = here.iter().position(|other| *other == id) else { return };
        let next = (at as isize + by).rem_euclid(here.len() as isize) as usize;
        self.show_dock(Some(DockTab::Terminal(here[next])));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::Receiver;

    use super::{
        super::tests::{at_gate, sent, session, worktree},
        *,
    };

    const OPEN: SessionId = SessionId(3);
    const OTHER: SessionId = SessionId(4);

    fn send(model: &mut Model, message: ServerMessage) {
        model.receive(Incoming::Message(message));
    }

    fn put(model: &mut Model, session: &Session) {
        send(model, ServerMessage::Run(session.run().into()));
    }

    fn opened() -> (Model, Receiver<Vec<u8>>) {
        let (mut model, rx) = super::super::tests::model(at_gate("aaa1"));
        put(&mut model, &session());
        put(&mut model, &Session { id: OTHER, ..session() });
        send(&mut model, ServerMessage::Worktree { worktree: worktree(8, "/r", None) });
        model.open_session(OPEN);
        sent(&rx);
        (model, rx)
    }

    #[test]
    fn each_session_keeps_its_own_terminals() {
        let (mut model, rx) = opened();
        let first = model.open_terminal().unwrap();
        let second = model.open_terminal().unwrap();
        assert_eq!(model.dock(), Some(DockTab::Terminal(second)));
        model.show_dock(Some(DockTab::Terminal(first)));
        model.open_session(OTHER);
        assert_eq!(model.dock(), None, "allí no hay ninguna");
        sent(&rx);
        let there = model.open_terminal().unwrap();
        assert!(sent(&rx).is_empty(), "el servicio no sabe nada");
        model.open_session(OPEN);
        assert_eq!(model.dock(), Some(DockTab::Terminal(first)), "la última que se usó aquí");
        assert_eq!(model.terminals().len(), 3, "ninguna se cierra al cambiar");
        assert!(model.terminals_at(Owner::Session(OTHER)).any(|t| t.id == there));
    }

    #[test]
    fn numbers_are_reused_and_there_is_a_limit() {
        let (mut model, _rx) = opened();
        let ids: Vec<_> = (0..MOST).map(|_| model.open_terminal().unwrap()).collect();
        assert_eq!(model.open_terminal(), None);
        model.close_terminal(ids[1]);
        model.open_terminal().unwrap();
        let mut numbers: Vec<_> = model.terminals().iter().map(|t| t.number).collect();
        numbers.sort();
        assert_eq!(numbers, (1..=MOST as u32).collect::<Vec<_>>());
    }

    #[test]
    fn closing_shows_another_one_or_hides_the_panel() {
        let (mut model, _rx) = opened();
        let [first, second] = [(); 2].map(|_| model.open_terminal().unwrap());
        model.next_terminal(1);
        assert_eq!(model.dock(), Some(DockTab::Terminal(first)));
        model.close_terminal(first);
        assert_eq!(model.dock(), Some(DockTab::Terminal(second)));
        model.close_terminal(second);
        assert_eq!(model.dock(), None);
    }

    #[test]
    fn what_loses_its_folder_loses_its_terminals() {
        let (mut model, _rx) = opened();
        model.open_terminal().unwrap();
        model.open_session(OTHER);
        model.open_terminal().unwrap();
        assert_eq!(model.terminals_in(WorktreeId(8)).len(), 2);
        put(&mut model, &Session { archived: true, ..session() });
        assert_eq!(model.terminals().len(), 1);
        let gone = Worktree { ready: false, ..worktree(8, "/r", None) };
        send(&mut model, ServerMessage::Worktree { worktree: gone });
        assert!(model.terminals().is_empty() && model.dock().is_none());
        assert_eq!(model.open_terminal(), None, "no hay carpeta");
    }

    #[test]
    fn the_panel_opens_where_it_was_left() {
        let (mut model, _rx) = opened();
        assert!(!model.show_panel(), "no hay nada: se abrirá una terminal");
        let terminal = model.open_terminal().unwrap();
        model.show_dock(Some(DockTab::Events));
        model.show_dock(None);
        assert!(model.show_panel());
        assert_eq!(model.dock(), Some(DockTab::Terminal(terminal)));
    }
}
