use stardust_core::{Pause, Queue, QueueChange};

use super::*;

fn change(session: SessionId, change: QueueChange) -> Command {
    Command::Queue { run: session.into(), change }
}

fn texts(queue: &Queue) -> Vec<&str> {
    queue.messages().iter().map(|queued| &queued.text[..]).collect()
}

fn said_by_people(talk: &Transcript) -> Vec<String> {
    let person = |content: &Content| match content {
        Content::Person { text, .. } => Some(text.clone()),
        _ => None,
    };
    talk.entries.iter().filter_map(|entry| person(&entry.content)).collect()
}

impl Fake {
    fn heard(&self) -> Vec<String> {
        self.said.borrow().iter().map(|(_, text)| text.clone()).collect()
    }

    async fn until_heard(&self, count: usize) {
        for _ in 0..500 {
            if self.said.borrow().len() >= count {
                return;
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("no llega: {:?}", self.heard());
    }
}

impl Client {
    async fn queue(&mut self, session: SessionId) -> Queue {
        self.seen.clear();
        self.conversation(session).await;
        let last = self.seen.iter().rev().find_map(|message| match message {
            ServerMessage::Queue { queue, .. } => Some(queue.clone()),
            _ => None,
        });
        last.expect("se cuenta antes de la conversación")
    }

    async fn until_paused(&mut self, session: SessionId) -> (Pause, Queue) {
        for _ in 0..500 {
            let queue = self.queue(session).await;
            if let Some(why) = queue.paused() {
                return (why.clone(), queue);
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("la cola no se para");
    }

    async fn until_calm(&mut self, session: SessionId) {
        for _ in 0..500 {
            if self.queue(session).await.is_empty() {
                return drop(self.turn(session).await);
            }
            sleep(Duration::from_millis(5)).await;
        }
        panic!("la cola no se vacía");
    }
}

#[test]
fn messages_wait_their_turn_and_go_out_in_order() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "espera").await;
        d.fake.until_heard(1).await;
        for text in ["uno", "dos", "tres", "cuatro"] {
            c.call(say(id, text)).await.unwrap();
        }
        assert_eq!(texts(&c.queue(id).await), ["uno", "dos", "tres", "cuatro"]);
        let edit = |message, text: &str| QueueChange::Edit { message, text: text.into() };
        c.call(change(id, edit(1, "DOS"))).await.unwrap();
        c.call(change(id, QueueChange::Remove { message: 2 })).await.unwrap();
        assert!(c.call(change(id, edit(1, " "))).await.is_err(), "no puede quedar vacío");
        let gone = c.call(change(id, edit(2, "x"))).await.unwrap_err();
        assert!(gone.contains("ya no está en espera"), "{gone}");
        assert_eq!(d.fake.heard(), ["espera"], "nada sale antes de tiempo");

        c.seen.clear();
        d.fake.release.notify_one();
        c.until_calm(id).await;
        assert_eq!(d.fake.heard(), ["espera", "uno", "DOS", "cuatro"]);
        let talk = c.conversation(id).await;
        assert_eq!(said_by_people(&talk), ["espera", "uno", "DOS", "cuatro"]);
        assert_eq!(talk.turns.len(), 4);
        assert_eq!(d.fake.resumed.borrow().len(), 1, "sigue el mismo agente");
        let waiting = c.worktree(id).await.status;
        assert_eq!(waiting, WorktreeStatus::Free);
    });
}

#[test]
fn a_turn_that_goes_wrong_keeps_the_queue_waiting() {
    for (first, why) in [
        ("cuelga", Pause::Stopped),
        ("espera y muere", Pause::Failed),
        ("espera y límite", Pause::Limit),
    ] {
        local(async {
            let d = Daemon::new(Fake::default()).await;
            let mut c = d.client().await;
            let id = c.open(&d, "espera").await;
            d.fake.until_heard(1).await;
            c.call(say(id, first)).await.unwrap();
            c.call(say(id, "después")).await.unwrap();
            c.call(say(id, "al final")).await.unwrap();
            d.fake.release.notify_one();
            d.fake.until_heard(2).await;
            if first == "cuelga" {
                c.call(interrupt(id)).await.unwrap();
            }
            let (paused, queue) = c.until_paused(id).await;
            assert_eq!((paused, texts(&queue)), (why, vec!["después", "al final"]));

            c.call(say(id, "esto ya")).await.unwrap();
            c.turn(id).await;
            assert_eq!(texts(&c.queue(id).await).len(), 2, "lo que espera no se mueve solo");
            c.call(change(id, QueueChange::Resume)).await.unwrap();
            c.until_calm(id).await;
            assert_eq!(d.fake.heard(), ["espera", first, "esto ya", "después", "al final"]);
        });
    }
}

#[test]
fn what_cannot_go_out_waits_and_says_why() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "espera").await;
        d.fake.until_heard(1).await;
        let at = |name: &str| d.dir.path().join(name);
        let send = |file: &str| {
            let order = Order::Say { step: Id::chat(), text: "mira".into(), files: vec![at(file)] };
            Command::Order { run: id.into(), order }
        };
        fs::write(at("nota.txt"), "uno").unwrap();
        fs::write(at("repo/suyo.txt"), "dos").unwrap();
        for file in ["nota.txt", "nota.txt", "nota.txt"] {
            c.call(send(file)).await.unwrap();
        }
        let queue = c.queue(id).await;
        let paths: Vec<_> = queue.messages().iter().map(|m| m.files[0].path.clone()).collect();
        fs::remove_file(at("nota.txt")).unwrap();
        c.call(change(id, QueueChange::Remove { message: 0 })).await.unwrap();
        for _ in 0..200 {
            if !paths[0].exists() {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!([0, 1, 2].map(|ix| paths[ix].exists()), [false, true, true]);
        fs::remove_dir_all(paths[2].parent().unwrap()).unwrap();

        d.fake.release.notify_one();
        let (why, queue) = c.until_paused(id).await;
        let Pause::NotSent { failure } = why else { panic!("{why:?}") };
        assert!(said(&failure).contains("nota.txt"), "{failure:?}");
        assert_eq!(queue.messages().len(), 1);
        let heard = d.fake.heard();
        assert_eq!(heard.len(), 2);
        assert!(heard[1].contains(paths[1].to_str().unwrap()), "{heard:?}");
        c.call(change(id, QueueChange::Resume)).await.unwrap();
        assert!(matches!(c.until_paused(id).await.0, Pause::NotSent { .. }));
        c.call(change(id, QueueChange::Remove { message: 2 })).await.unwrap();
        assert_eq!(c.queue(id).await.paused(), None);
    });
}

#[test]
fn a_restart_keeps_the_queue_and_never_sends_a_message_twice() {
    local(async {
        let mut d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "espera").await;
        d.fake.until_heard(1).await;
        for text in ["dos espera", "tres"] {
            c.call(say(id, text)).await.unwrap();
        }
        d.fake.release.notify_one();
        d.fake.until_heard(2).await;
        let cut = tempfile::tempdir().unwrap();
        for file in ["stardust.db", "stardust.db-wal"] {
            fs::copy(d.dir.path().join("data").join(file), cut.path().join(file)).unwrap();
        }
        let saved = Store::open(cut.path(), 10).unwrap().1;
        let queue = &saved.sessions[0].queue;
        assert_eq!(texts(queue), ["tres"], "ya no está en la cola cuando el agente lo oye");
        assert_eq!(said_by_people(saved.sessions[0].transcript()), ["espera", "dos espera"]);

        d.restart().await;
        let mut c = d.client().await;
        let queue = c.queue(id).await;
        assert_eq!((queue.paused(), texts(&queue)), (Some(&Pause::Closed), vec!["tres"]));
        sleep(Duration::from_millis(50)).await;
        assert_eq!(d.fake.heard().len(), 2, "tras reiniciar no sale nada solo");
        c.call(change(id, QueueChange::Resume)).await.unwrap();
        c.until_calm(id).await;
        assert_eq!(d.fake.heard(), ["espera", "dos espera", "tres"]);
    });
}

#[test]
fn a_session_can_be_archived_discarded_or_deleted_with_messages_waiting() {
    local(async {
        let d = Daemon::new(Fake::default()).await;
        let mut c = d.client().await;
        let id = c.open(&d, "cuelga").await;
        d.fake.until_heard(1).await;
        c.call(say(id, "luego")).await.unwrap();
        c.call(interrupt(id)).await.unwrap();
        c.until_paused(id).await;
        c.turn(id).await;
        c.call(Command::Archive { run: id.into(), archived: true }).await.unwrap();
        while d.fake.talking.get() > 0 {
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(texts(&c.queue(id).await), ["luego"], "archivar no la envía ni la pierde");
        let tree = c.worktree(id).await;
        c.call(Command::DiscardWorktree { worktree: tree.id }).await.unwrap();
        assert_eq!(texts(&c.queue(id).await), ["luego"]);
        assert_eq!(d.fake.heard(), ["cuelga"]);

        c.call(say(id, "cuelga")).await.unwrap();
        d.fake.until_heard(2).await;
        c.call(change(id, QueueChange::Resume)).await.unwrap();
        c.call(delete(id)).await.unwrap();
        assert!(c.sessions().await.is_empty());
        assert_eq!(d.fake.heard(), ["cuelga", "cuelga"], "borrar no envía lo que esperaba");
    });
}

#[test]
fn work_that_cannot_be_saved_also_stops_the_queue() {
    local(async {
        let d = Daemon::new(Fake { commit_fails: Cell::new(true), ..Fake::default() }).await;
        let mut c = d.client().await;
        let id = c.open(&d, "espera").await;
        d.fake.until_heard(1).await;
        c.call(say(id, "luego")).await.unwrap();
        d.fake.release.notify_one();
        let (why, queue) = c.until_paused(id).await;
        assert_eq!((why, texts(&queue)), (Pause::Failed, vec!["luego"]));
        assert_eq!(d.fake.heard(), ["espera"]);
    });
}
