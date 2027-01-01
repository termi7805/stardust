use std::{cell::RefCell, fs, os::unix::fs::PermissionsExt, process::Command, rc::Rc};

use gpui::{AsyncApp, QuitMode};
use stardust_core::{
    DeliveryKind, DiffStat, Engine, Engines, Job as Workflow, JobId, JobSpec, Origin, WorktreeId,
    protocol::{Reply, ServerMessage, System},
};
use tempfile::TempDir;

use super::*;
use crate::{
    client::{Incoming, Link, SUBSCRIBE_ID},
    talk::Turn as Spoken,
};

const FAKE: &str = r#"#!/bin/sh
data="$(dirname "$0")"
[ "$1" = settings ] && { cat "$data/settings"; exit 0; }
[ "$1" = info ] && [ -e "$data/plain" ] && { echo '{"historyFormat":1}'; exit 0; }
[ "$1" = info ] && { echo '{"historyFormat":1,"earlierResult":true}'; exit 0; }
echo $$ >> "$data/pids"
echo "$PWD $6 $7 $8" >> "$data/runs"
rm -f "$data/earlier"
for one in "$@"; do [ "$last" = --earlier ] && cat "$one" > "$data/earlier"; last="$one"; done
[ -e "$data/slow" ] && sleep 60
while [ -e "$data/hold" ]; do sleep 0.02; done
[ -e "$data/broken" ] && { echo "stardome: broken" >&2; exit 2; }
cat "$data/answer"
"#;

struct Stage {
    dir: TempDir,
    model: Entity<Model>,
    reviews: Entity<Reviews>,
}

fn answer(complete: bool, paths: &[&str]) -> String {
    let one = |path: &&str| {
        serde_json::json!({"severity": "high", "blocks": true, "text": "t", "fix": "f", "name": "Key",
            "places": [{"id": "0123456789ab", "path": path, "line": 1, "removed": false}]})
    };
    let findings: Vec<_> = paths.iter().map(one).collect();
    let notes: &[&str] = if complete { &[] } else { &["b.go"] };
    let all = serde_json::json!({"format": 1, "title": "x", "complete": complete,
        "notes": notes, "findings": findings});
    all.to_string()
}

fn git(folder: &Path, args: &[&str]) {
    let who = ["-c", "user.name=a", "-c", "user.email=a@a"];
    let done = Command::new("git").arg("-C").arg(folder).args(who).args(args).output().unwrap();
    assert!(done.status.success(), "{args:?} {}", String::from_utf8_lossy(&done.stderr));
}

fn setup(dir: &Path) -> Setup {
    Setup {
        program: Some(dir.join("bin/stardome")),
        on: true,
        auto: true,
        least: Level::Low,
        in_code: true,
        place: Some(dir.join("reviews")),
    }
}

fn play(scene: impl AsyncFnOnce(&mut Stage, &mut AsyncApp) + 'static) {
    let failed = Rc::new(RefCell::new(true));
    let ended = failed.clone();
    let app = gpui_platform::headless().with_quit_mode(QuitMode::Explicit);
    app.run(move |cx| {
        let dir = tempfile::tempdir().unwrap();
        for name in ["bin", "p", "q"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        let program = dir.path().join("bin/stardome");
        fs::write(&program, FAKE).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["p", "q"] {
            let folder = dir.path().join(name);
            git(&folder, &["init", "-q", "-b", "main"]);
            for file in ["mine.txt", "other.txt", "both.txt"] {
                fs::write(folder.join(file), "x\n").unwrap();
            }
            git(&folder, &["add", "-A"]);
            git(&folder, &["commit", "-q", "-m", "x"]);
        }
        let (model, reviews) = open(dir.path(), cx);
        let mut stage = Stage { dir, model, reviews };
        act(&stage.model, cx, |m| m.receive(Incoming::Message(state(vec![], &[]))));
        cx.spawn(async move |cx| {
            scene(&mut stage, cx).await;
            *ended.borrow_mut() = false;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    assert!(!*failed.borrow());
}

fn open(dir: &Path, cx: &mut App) -> (Entity<Model>, Entity<Reviews>) {
    let model = cx.new(|_| Model::new(Link::for_test().0));
    let reviews = start(&model, setup(dir), cx);
    (model, reviews)
}

fn state(worktrees: Vec<Worktree>, sessions: &[Session]) -> ServerMessage {
    let reply = Reply::State {
        events: vec![],
        system: System { running_nodes: 0, max_running: 4, available_mb: 0, total_mb: 0 },
        runs: sessions.iter().map(|session| session.run().into()).collect(),
        projects: vec![],
        worktrees,
        commands: vec![],
        tasks: vec![],
        security: Default::default(),
        permission_mode: Default::default(),
        watched: vec![],
    };
    ServerMessage::Reply { id: SUBSCRIBE_ID, result: Ok(reply) }
}

async fn until(cx: &mut AsyncApp, what: &str, done: impl Fn(&mut App) -> bool) {
    for _ in 0..1000 {
        if cx.update(|cx| done(cx)) {
            return;
        }
        cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
    }
    panic!("no ha llegado a pasar: {what}");
}

impl Stage {
    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn runs(&self) -> usize {
        fs::read_to_string(self.path("bin/runs")).unwrap_or_default().lines().count()
    }

    fn send(&self, message: ServerMessage, cx: &mut AsyncApp) {
        cx.update(|cx| act(&self.model, cx, |m| m.receive(Incoming::Message(message))));
    }

    fn tree(&self, id: u32, folder: &str, in_place: bool, busy: &[u32], cx: &mut AsyncApp) {
        let worktree = self.worktree(id, folder, in_place, busy);
        self.send(ServerMessage::Worktree { worktree }, cx);
    }

    fn worktree(&self, id: u32, folder: &str, in_place: bool, busy: &[u32]) -> Worktree {
        let path = self.path(folder);
        let base = git::commit(&path, "HEAD").unwrap();
        let origin = Origin {
            repo: path.clone(),
            path,
            branch: "main".into(),
            base_branch: "main".into(),
            base,
        };
        let mut worktree = Worktree::of_checkout(WorktreeId(id), origin, 0);
        worktree.in_place = in_place;
        worktree.diff = DiffStat { files: 1, ..DiffStat::default() };
        busy.iter().for_each(|id| _ = worktree.enter(SessionId(*id)).unwrap());
        worktree
    }

    fn turn(&self, id: u32, tree: u32, turn: u32, working: bool, cx: &mut AsyncApp) {
        self.send(ServerMessage::Run(session(id, tree, turn, working).run().into()), cx);
    }

    async fn started(&self, id: u32, cx: &mut AsyncApp) {
        let reviews = self.reviews.clone();
        until(cx, "empezar el turno", move |cx| {
            let reviews = reviews.read(cx);
            !reviews.turns.contains_key(&SessionId(id)) && reviews.records[&SessionId(id)].due
        })
        .await;
    }

    fn seen(&self, id: u32, cx: &mut AsyncApp) -> Option<Arc<Seen>> {
        cx.update(|cx| self.reviews.read(cx).of(SessionId(id)))
    }

    async fn reviewed(&self, id: u32, cx: &mut AsyncApp) -> Arc<Seen> {
        let reviews = self.reviews.clone();
        until(cx, "acabar la revisión", move |cx| {
            let reviews = reviews.read(cx);
            let known = reviews.records.get(&SessionId(id));
            let done = known.is_some_and(|r| !r.due && r.outcome.is_some());
            done && reviews.running.is_none()
        })
        .await;
        self.seen(id, cx).unwrap()
    }

    async fn reopen(&mut self, turn: u32, cx: &mut AsyncApp) {
        cx.background_executor().timer(std::time::Duration::from_millis(300)).await;
        cx.update(|cx| {
            self.reviews.update(cx, |reviews, _| reviews.cancel(|_| true));
            (self.model, self.reviews) = open(self.dir.path(), cx);
        });
        let worktree = self.worktree(1, "p", false, &[]);
        self.send(state(vec![worktree], &[session(1, 1, turn, false)]), cx);
    }
}

fn session(id: u32, tree: u32, turn: u32, working: bool) -> Session {
    Session {
        id: SessionId(id),
        title: "x".into(),
        worktree: WorktreeId(tree),
        engine: Engine::default(),
        status: if working { SessionStatus::Working } else { SessionStatus::Done },
        archived: false,
        model: None,
        created_at: 7,
        subagents: vec![],
        turn: Spoken { number: turn, started_at: now_ms() },
    }
}

fn paths(seen: &Seen) -> Vec<String> {
    let review = seen.review.as_ref().unwrap();
    review.findings.iter().map(|one| one.path.display().to_string()).collect()
}

#[test]
fn a_finished_turn_is_reviewed_once_and_only_shows_what_matters() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.tree(1, "p", false, &[1], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        assert_eq!(stage.runs(), 0, "mientras trabaja no se revisa");
        stage.write("p/mine.txt", "key\n");
        stage.tree(1, "p", false, &[], cx);
        stage.turn(1, 1, 1, false, cx);
        let seen = stage.reviewed(1, cx).await;
        assert!(seen.matters() && !seen.old && seen.found() == 1);
        stage.turn(1, 1, 1, false, cx);
        assert_eq!(stage.runs(), 1);

        stage.write("bin/answer", &answer(true, &[]));
        stage.write("p/mine.txt", "clean\n");
        cx.update(|cx| stage.reviews.update(cx, |r, cx| r.look(SessionId(1), cx)));
        let reviews = stage.reviews.clone();
        until(cx, "quedar antigua", move |cx| {
            reviews.read(cx).of(SessionId(1)).is_some_and(|seen| seen.old)
        })
        .await;
        assert_eq!(stage.runs(), 1, "no se repite hasta que acabe el agente");
        stage.turn(1, 1, 2, true, cx);
        stage.started(1, cx).await;
        stage.turn(1, 1, 2, false, cx);
        let seen = stage.reviewed(1, cx).await;
        assert!(!seen.matters() && !seen.old);
        assert_eq!((told(&seen).as_str(), stage.runs()), (t!(reviews.none), 2));
        let calm = cx.update(|cx| stage.model.read(cx).notice.is_none());
        assert!(calm, "sin avisos emergentes");
    });
}

#[test]
fn an_incomplete_review_and_a_failure_are_told_apart() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(false, &[]));
        stage.tree(1, "p", false, &[], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        stage.turn(1, 1, 1, false, cx);
        let part = stage.reviewed(1, cx).await;
        assert!(part.matters() && !part.finished());
        assert_eq!(told(&part), t!(reviews.part));
        stage.write("bin/broken", "");
        stage.write("p/mine.txt", "other\n");
        stage.turn(1, 1, 2, true, cx);
        stage.started(1, cx).await;
        stage.turn(1, 1, 2, false, cx);
        let failed = stage.reviewed(1, cx).await;
        assert!(failed.matters() && failed.review.is_err());
        assert!(told(&failed).contains("broken"), "{}", told(&failed));
    });
}

#[test]
fn what_was_already_there_is_not_blamed_on_the_session() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt", "other.txt", "both.txt"]));
        stage.write("p/other.txt", "de la persona\n");
        stage.write("p/both.txt", "de la persona\n");
        stage.tree(1, "p", true, &[1], cx);
        cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        stage.write("p/mine.txt", "del agente\n");
        stage.write("p/both.txt", "de los dos\n");
        git(&stage.path("p"), &["add", "mine.txt"]);
        git(&stage.path("p"), &["commit", "-q", "-m", "del agente"]);
        stage.tree(1, "p", true, &[], cx);
        stage.turn(1, 1, 1, false, cx);
        let seen = stage.reviewed(1, cx).await;
        assert_eq!(paths(&seen), ["mine.txt", "both.txt"]);
        let Coverage { before, both, unsure, excludes, .. } = seen.coverage;
        assert_eq!((before, both, unsure, excludes), (1, 1, false, false));
        let runs = fs::read_to_string(stage.path("bin/runs")).unwrap();
        let first = git::commit(&stage.path("p"), "HEAD~1").unwrap();
        assert!(runs.contains(&first), "el commit del agente no cambia con qué se compara");

        stage.write("p/other.txt", "otra vez la persona\n");
        cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
        stage.turn(1, 1, 2, true, cx);
        stage.started(1, cx).await;
        fs::write(stage.path("p/.git/info/exclude"), "oculto\n").unwrap();
        stage.turn(1, 1, 2, false, cx);
        let seen = stage.reviewed(1, cx).await;
        assert_eq!(paths(&seen), ["mine.txt", "both.txt"], "lo de antes sigue siendo suyo");
        assert!(seen.coverage.excludes && !seen.finished());
    });
}

#[test]
fn stardome_is_only_told_who_made_a_change_when_it_is_certain() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        let by = |stage: &Stage| {
            let runs = fs::read_to_string(stage.path("bin/runs")).unwrap();
            let last = runs.lines().last().unwrap().split(' ').skip(2);
            let last: Vec<_> = last.take_while(|word| *word != "--earlier").collect();
            last.join(" ").trim().to_owned()
        };
        let turn = async |stage: &Stage, number: u32, model: &str, cx: &mut AsyncApp| {
            let told = |working| {
                let session = session(1, 1, number, working);
                let engine = Engine::new(stardust_core::Backend::Claude, Some(model));
                let session = Session { engine, ..session };
                ServerMessage::Run(session.run().into())
            };
            stage.send(told(true), cx);
            stage.started(1, cx).await;
            stage.write("p/mine.txt", &format!("{number}\n"));
            stage.send(told(false), cx);
            stage.reviewed(1, cx).await;
        };
        stage.tree(1, "p", false, &[], cx);
        turn(stage, 1, "one", cx).await;
        assert_eq!(by(stage), "--agent=claude --model=one");
        turn(stage, 2, "two", cx).await;
        assert_eq!(by(stage), "--agent=claude --model=two");
        stage.write("p/other.txt", "de la persona\n");
        cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
        turn(stage, 3, "two", cx).await;
        assert_eq!(by(stage), "", "hay cambios de otra mano");
    });
}

#[test]
fn sessions_take_turns_and_a_new_turn_replaces_the_review() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.write("bin/hold", "");
        for (id, folder) in [(1, "p"), (2, "q")] {
            stage.tree(id, folder, false, &[], cx);
            stage.turn(id, id, 1, true, cx);
            stage.started(id, cx).await;
            stage.write(&format!("{folder}/mine.txt"), folder);
            stage.turn(id, id, 1, false, cx);
        }
        let (bin, reviews) = (stage.path("bin/runs"), stage.reviews.clone());
        until(cx, "que una espere a la otra", move |cx| {
            let waiting = reviews.read(cx).queue.len() == 1;
            waiting && fs::read_to_string(&bin).is_ok_and(|runs| runs.lines().count() == 1)
        })
        .await;
        let first = fs::read_to_string(stage.path("bin/pids")).unwrap();
        stage.turn(1, 1, 2, true, cx);
        let gone = PathBuf::from("/proc").join(first.trim());
        until(cx, "detener la que ya no vale", move |_| !gone.exists()).await;
        stage.started(1, cx).await;
        fs::remove_file(stage.path("bin/hold")).unwrap();
        stage.reviewed(2, cx).await;
        assert!(stage.seen(1, cx).is_none(), "la revisión detenida no deja resultado");
        stage.turn(1, 1, 2, false, cx);
        stage.reviewed(1, cx).await;
        assert_eq!(stage.runs(), 3);
    });
}

#[test]
fn what_finished_while_closed_is_reviewed_on_opening() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.tree(1, "p", false, &[1], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        stage.write("p/mine.txt", "key\n");
        stage.reopen(1, cx).await;
        assert_eq!(stage.reviewed(1, cx).await.found(), 1);
        stage.reopen(1, cx).await;
        assert_eq!(stage.seen(1, cx).unwrap().found(), 1, "se recuerda");
        cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
        assert_eq!(stage.runs(), 1, "una sola vez");
    });
}

#[test]
fn discarding_the_session_or_turning_it_off_stops_the_review() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &[]));
        stage.write("bin/slow", "");
        stage.tree(1, "p", false, &[], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        stage.turn(1, 1, 1, false, cx);
        let pids = stage.path("bin/pids");
        until(cx, "empezar", move |_| pids.exists()).await;
        let pid = fs::read_to_string(stage.path("bin/pids")).unwrap();
        let run = stardust_core::run::RunId::Session(SessionId(1));
        stage.send(ServerMessage::RunRemoved { run }, cx);
        let gone = PathBuf::from("/proc").join(pid.trim());
        until(cx, "acabar", move |_| !gone.exists()).await;
        let (saved, reviews) = (stage.path("reviews/1.json"), stage.reviews.clone());
        until(cx, "olvidarla", move |cx| !saved.exists() && reviews.read(cx).running.is_none())
            .await;
        assert!(cx.update(|cx| stage.reviews.read(cx).records.is_empty()));
    });
}

#[test]
fn without_stardome_or_turned_off_nothing_runs() {
    play(async |stage, cx| {
        assert!(cx.update(|cx| stage.model.read(cx).notice.is_none()));
        until(cx, "ofrecerla", |_| true).await;
        cx.update(|cx| {
            stage.reviews.update(cx, |reviews, cx| {
                reviews.setup.auto = false;
                reviews.arrange(cx);
            })
        });
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.tree(1, "p", false, &[], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.started(1, cx).await;
        stage.write("p/mine.txt", "key\n");
        stage.turn(1, 1, 1, false, cx);
        cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
        assert_eq!((stage.runs(), stage.seen(1, cx).is_none()), (0, true));
        cx.update(|cx| stage.reviews.update(cx, |reviews, cx| reviews.ask(SessionId(1), cx)));
        assert_eq!(stage.reviewed(1, cx).await.found(), 1, "a mano sí");
        assert!(cx.update(|cx| stage.model.read(cx).notice.is_some()), "responde a quien la pide");

        fs::remove_file(stage.path("bin/stardome")).unwrap();
        cx.update(|cx| stage.reviews.update(cx, |reviews, cx| reviews.is_on(cx)));
        assert!(stage.seen(1, cx).is_none());
        assert!(!cx.update(|cx| stage.model.read(cx).reviewed));
    });
}

#[test]
fn a_review_stopped_by_a_neighbour_is_repeated() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt", "other.txt"]));
        stage.write("bin/hold", "");
        stage.tree(1, "p", true, &[1], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.turn(2, 1, 1, false, cx);
        stage.started(1, cx).await;
        stage.write("p/mine.txt", "de la primera\n");
        stage.turn(1, 1, 1, false, cx);
        let runs = stage.path("bin/runs");
        until(cx, "empezar", move |_| runs.exists()).await;
        stage.turn(2, 1, 2, true, cx);
        stage.started(2, cx).await;
        fs::remove_file(stage.path("bin/hold")).unwrap();
        stage.write("p/other.txt", "de la segunda\n");
        stage.turn(2, 1, 2, false, cx);
        assert_eq!(paths(&*stage.reviewed(2, cx).await), ["other.txt"]);
        let first = stage.reviewed(1, cx).await;
        assert_eq!(paths(&first), ["mine.txt"]);
        assert_eq!(first.coverage.before, 1);
    });
}

#[test]
fn a_review_that_is_still_stopping_is_also_repeated() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.write("bin/hold", "");
        stage.tree(1, "p", true, &[1], cx);
        stage.turn(1, 1, 1, true, cx);
        stage.turn(2, 1, 1, false, cx);
        stage.started(1, cx).await;
        stage.write("p/mine.txt", "de la primera\n");
        stage.turn(1, 1, 1, false, cx);
        let runs = stage.path("bin/runs");
        until(cx, "empezar", move |_| runs.exists()).await;
        stage.turn(2, 1, 2, true, cx);
        let waits = cx.update(|cx| {
            stage.reviews.update(cx, |reviews, cx| {
                assert!(reviews.running.as_ref().unwrap().stop.load(Ordering::Relaxed));
                reviews.ask_neighbours(SessionId(2), cx);
                reviews.looking.contains_key(&SessionId(1))
            })
        });
        assert!(waits, "nobody would review it");
        fs::remove_file(stage.path("bin/hold")).unwrap();
        stage.turn(2, 1, 2, false, cx);
        assert_eq!(paths(&*stage.reviewed(1, cx).await), ["mine.txt"]);
    });
}

fn at_gate(folder: &Path, commit: &str) -> Workflow {
    let spec = JobSpec {
        name: "x".into(),
        repo: folder.into(),
        base_branch: "main".into(),
        task: "x".into(),
        delivery: DeliveryKind::Merge,
        permission_mode: None,
        workflow: stardust_core::Workflow::standard("", "true", &Engines::default()),
    };
    let mut job = Workflow::new(JobId(1), spec, 0).unwrap();
    for id in job.nodes.iter().map(|node| node.spec.id.clone()).collect::<Vec<_>>() {
        let attempt = job.start(&id, 1).unwrap();
        job.finish(&id, attempt, commit.into(), DiffStat::default(), String::new(), 2).unwrap();
    }
    job
}

#[test]
fn what_waits_for_approval_is_reviewed_at_its_commit() {
    play(async |stage, cx| {
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        let settings = |personal: bool| {
            format!(r#"{{"file": "rules.toml", "default": {{"exists": {personal}}}}}"#)
        };
        stage.write("bin/settings", &settings(false));
        let name = {
            let job = at_gate(&stage.path("p"), "a");
            job.folder_of(&job.nodes.last().unwrap().spec.id).to_string()
        };
        fs::rename(stage.path("q"), stage.path(&name)).unwrap();
        let folder = stage.path(&name);
        let mut worktree = stage.worktree(9, &name, false, &[]);
        worktree.job = Some(JobId(1));
        stage.write(&format!("{name}/mine.txt"), "key\n");
        git(&folder, &["commit", "-q", "-a", "-m", "x"]);
        let commit = git::commit(&folder, "HEAD").unwrap();
        let job = at_gate(&folder, &commit);
        stage.send(ServerMessage::Worktree { worktree: worktree.clone() }, cx);
        stage.send(ServerMessage::Run((&job).into()), cx);
        cx.update(|cx| act(&stage.model, cx, |m| m.open_job(JobId(1))));
        let gate = cx.update(|cx| stage.model.read(cx).gate()).expect("espera a la persona");
        assert_eq!((&gate.commit, &gate.folder), (&commit, &folder));

        let ask = |cx: &mut AsyncApp| {
            cx.update(|cx| stage.reviews.update(cx, |reviews, cx| reviews.ask_gate(true, cx)))
        };
        let seen = async |cx: &mut AsyncApp| {
            let (reviews, wanted) = (stage.reviews.clone(), gate.clone());
            until(cx, "revisar lo que espera", move |cx| {
                !reviews.read(cx).is_reviewing_gate(&wanted)
            })
            .await;
            cx.update(|cx| stage.reviews.read(cx).of_gate(&gate)).unwrap()
        };
        ask(cx);
        let first = seen(cx).await;
        assert_eq!((first.found(), first.blocks), (1, 0), "sin reglas propias solo avisa");
        assert_eq!(told(&first), t!(reviews.one_here));

        stage.write("bin/settings", &settings(true));
        ask(cx);
        assert_eq!(seen(cx).await.blocks, 1, "la persona ha elegido sus reglas");
        cx.update(|cx| {
            stage.reviews.update(cx, |reviews, cx| {
                reviews.setup.on = false;
                reviews.arrange(cx);
            });
            assert!(stage.reviews.read(cx).of_gate(&gate).is_none(), "apagado no se ve nada");
            stage.reviews.update(cx, |reviews, cx| {
                reviews.setup.on = true;
                reviews.arrange(cx);
            });
        });

        stage.write(&format!("{name}/mine.txt"), "otra cosa\n");
        ask(cx);
        let moved = seen(cx).await;
        assert!(moved.review.is_err() && moved.blocks == 0, "no es lo que se va a aprobar");
        assert!(told(&moved).contains(t!(reviews.moved)));
    });
}

fn compared(places: &[(&str, bool)], gone: &[&str], unclear: &[&str]) -> String {
    let one = |(path, known): &(&str, bool)| {
        serde_json::json!({"severity": "high", "text": "t", "fix": "f", "name": "Key",
            "places": [{"path": path, "line": 1, "removed": false, "earlier": known}]})
    };
    let past = |path: &&str| {
        serde_json::json!({"severity": "high", "name": "Key", "path": path,
        "reason": "Silenced."})
    };
    let all = serde_json::json!({"format": 1, "title": "x", "complete": true, "notes": [],
        "findings": places.iter().map(one).collect::<Vec<_>>(),
        "earlier": {"partial": false, "gone": gone.iter().map(past).collect::<Vec<_>>(),
            "unclear": unclear.iter().map(past).collect::<Vec<_>>()}});
    all.to_string()
}

impl Stage {
    async fn works(&self, turn: u32, text: &str, cx: &mut AsyncApp) -> Arc<Seen> {
        self.tree(1, "p", false, &[1], cx);
        self.turn(1, 1, turn, true, cx);
        self.started(1, cx).await;
        for name in ["mine.txt", "other.txt", "both.txt"] {
            self.write(&format!("p/{name}"), text);
        }
        self.tree(1, "p", false, &[], cx);
        self.turn(1, 1, turn, false, cx);
        self.reviewed(1, cx).await
    }

    fn earlier(&self) -> Option<String> {
        fs::read_to_string(self.path("bin/earlier")).ok()
    }
}

#[test]
fn after_a_fix_it_tells_what_is_solved_what_is_left_and_what_is_new() {
    play(async |stage, cx| {
        let first = answer(true, &["mine.txt", "other.txt"]);
        stage.write("bin/answer", &first);
        let seen = stage.works(1, "one\n", cx).await;
        assert_eq!((seen.since(), stage.earlier()), (None, None));

        let places = [("other.txt", true), ("both.txt", false)];
        let second = compared(&places, &["mine.txt"], &["both.txt"]);
        stage.write("bin/answer", &second);
        let seen = stage.works(2, "two\n", cx).await;
        assert_eq!(stage.earlier().as_ref(), Some(&first));
        let parts = [
            t!(reviews.one_solved),
            t!(reviews.one_left),
            t!(reviews.one_new),
            t!(reviews.one_unclear),
        ];
        let since = t!(reviews.since, parts = parts.join(", "));
        assert_eq!(seen.since().as_ref(), Some(&since));
        assert!(seen.doubts()[0].contains("Silenced.") && !seen.settled());
        assert_eq!(seen.solved(), [t!(reviews.gone, name = "Key", path = "mine.txt")]);

        let runs = stage.runs();
        let same = stage.works(3, "two\n", cx).await;
        assert_eq!((same.since().as_ref(), stage.runs()), (Some(&since), runs), "no hay cambios");
        cx.update(|cx| stage.reviews.update(cx, |reviews, cx| reviews.ask(SessionId(1), cx)));
        let all = stage.path("bin/runs");
        let count = move || fs::read_to_string(&all).unwrap().lines().count();
        until(cx, "repetirla", move |_| count() > runs).await;
        assert_eq!(stage.reviewed(1, cx).await.since(), Some(since));
        assert_eq!(stage.earlier(), Some(first), "se compara con lo mismo que antes");

        stage.write("bin/broken", "");
        let failed = stage.works(4, "three\n", cx).await;
        assert!(failed.review.is_err() && failed.since().is_none());
        fs::remove_file(stage.path("bin/broken")).unwrap();
        stage.works(5, "four\n", cx).await;
        assert_eq!(stage.earlier(), Some(second), "la que ha fallado no cuenta");
    });
}

#[test]
fn a_stardome_that_cannot_compare_only_reviews() {
    play(async |stage, cx| {
        stage.write("bin/plain", "");
        stage.write("bin/answer", &answer(true, &["mine.txt"]));
        stage.works(1, "one\n", cx).await;
        stage.write("bin/answer", &answer(true, &["other.txt"]));
        let seen = stage.works(2, "two\n", cx).await;
        assert_eq!((stage.runs(), stage.earlier(), seen.since()), (2, None, None));
        assert!(cx.update(|cx| stage.reviews.read(cx).to_fix(SessionId(1))).is_some());
    });
}
