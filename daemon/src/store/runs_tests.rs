use std::{fs, iter::empty};

use serde_json::json;
use stardust_core::{
    Notice, ToolKind,
    run::{Content, Write},
};
use stardust_texts::{Lang, set_lang};

use super::{sample::*, *};

type Rows = Vec<(String, i64, Option<String>, Option<i64>, Vec<u8>)>;

fn open(dir: &Path) -> (Store, Saved) {
    set_lang(Lang::Es);
    Store::open(dir, usize::MAX >> 1).unwrap()
}

fn unreadable(db: &Connection) -> Rows {
    let sql = "SELECT origin, number, step, position, data FROM unreadable ORDER BY id";
    let mut query = db.prepare(sql).unwrap();
    let read = |r: &rusqlite::Row| {
        let data = r.get_ref(4)?.as_bytes().unwrap().to_vec();
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, data))
    };
    query.query_map([], read).unwrap().map(Result::unwrap).collect()
}

fn count(db: &Connection, table: &str) -> i64 {
    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap()
}

fn keep(store: &mut Store, records: &[Record], sessions: &[SessionRecord]) {
    store.save(records.iter(), &[], &[]).unwrap();
    store.save_sessions((sessions.iter(), empty(), worktrees().iter()), (&[], &[])).unwrap();
}

struct Old {
    records: Vec<Record>,
    sessions: Vec<SessionRecord>,
    subagents: Vec<(SessionId, String, Transcript)>,
}

fn write_v9(dir: &Path) -> Old {
    let records: Vec<_> = (1..=130).map(workflow).collect();
    let mut sessions: Vec<_> = (1..=9).map(|id| session(id, id % 5, 40)).collect();
    sessions.push(session(10, 200, 4000));
    assert!(sessions[9].transcript().first > 0, "ya ha olvidado el principio");
    let named = |(n, name): (u32, &str)| (SessionId(n), name.to_owned(), talk(n, 9));
    let subagents: Vec<_> =
        [(2, "z"), (2, "a"), (3, "chat"), (4, "a")].into_iter().map(named).collect();
    let db = Connection::open(dir.join("stardust.db")).unwrap();
    db.execute_batch(migrate::tables::OLD).unwrap();
    db.execute_batch(
        "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         INSERT INTO settings VALUES ('last_session', '20'), ('last_discarded', '140');
         INSERT INTO unreadable VALUES (7, x'00ff'), (150, 'de antes');
         INSERT INTO jobs VALUES (131, '{\"raro\":1}'), (132, x'ff00');
         INSERT INTO sessions VALUES (30, x'ff00'), (31, '{\"run\":');
         INSERT INTO subagents VALUES (30, 'suyo', '{}'), (5, 'roto', '{\"first\":');
         PRAGMA user_version = 9;",
    )
    .unwrap();
    let put = |sql: &str, id: u32, data: String| db.execute(sql, params![id, data]).unwrap();
    for record in &records {
        let data = serde_json::to_string(record).unwrap();
        put("INSERT INTO jobs VALUES (?, ?)", record.job.id.0, data);
    }
    for record in &sessions {
        let data = migrate::tables::session_json(record).unwrap();
        put("INSERT INTO sessions VALUES (?, ?)", record.id.0, data);
    }
    let other = migrate::tables::session_json(&sessions[0]).unwrap();
    put("INSERT INTO sessions VALUES (?, ?)", 32, other);
    for worktree in worktrees() {
        let data = serde_json::to_string(&worktree).unwrap();
        put("INSERT INTO worktrees VALUES (?, ?)", worktree.id.0, data);
    }
    for (session, id, transcript) in &subagents {
        let data = serde_json::to_string(transcript).unwrap();
        db.execute("INSERT INTO subagents VALUES (?, ?, ?)", params![session.0, id, data]).unwrap();
    }
    Old { records, sessions, subagents }
}

#[test]
fn version_9_moves_every_run_and_keeps_what_it_cannot_read() {
    let dir = tempfile::tempdir().unwrap();
    let old = write_v9(dir.path());
    let other = migrate::tables::session_json(&old.sessions[0]).unwrap().into_bytes();
    for warnings in [7, 0] {
        let (store, saved) = open(dir.path());
        assert_eq!(saved.warnings.len(), warnings, "se avisa una vez");
        assert_eq!(json!(saved.records), json!(old.records), "también los terminados");
        assert_eq!(saved.sessions.len(), old.sessions.len());
        for (new, old) in saved.sessions.iter().zip(&old.sessions) {
            assert_eq!(new.transcript(), old.transcript());
            assert_eq!(new.now(), old.now());
            assert_eq!((&new.resume, &new.accepted), (&old.resume, &old.accepted));
            assert_eq!(new.info(), old.info());
            assert_eq!(
                (new.run.title(), new.run.archived(), new.run.created_at()),
                (old.run.title(), old.run.archived(), old.run.created_at())
            );
        }
        for (session, id, transcript) in &old.subagents {
            assert_eq!(store.subagent(*session, id).unwrap().as_ref(), Some(transcript));
        }
        assert_eq!(json!(saved.worktrees), json!(worktrees()));
        assert_eq!((saved.next_job, saved.next_session), (151, 33), "no se repite ningún número");
        let run = |origin: &str, number, data: &[u8]| {
            (origin.to_owned(), number, None, None, data.to_vec())
        };
        let inside = |number, step: &str, data: &[u8]| {
            ("session".to_owned(), number, Some(step.to_owned()), None, data.to_vec())
        };
        let expected = [
            run("workflow", 7, &[0, 0xff]),
            run("workflow", 150, b"de antes"),
            run("workflow", 131, b"{\"raro\":1}"),
            run("workflow", 132, &[0xff, 0]),
            run("session", 30, &[0xff, 0]),
            run("session", 31, b"{\"run\":"),
            run("session", 32, &other),
            inside(30, "suyo", b"{}"),
            inside(5, "roto", b"{\"first\":"),
        ];
        assert_eq!(unreadable(&store.db), expected);
        let left = "SELECT count(*) FROM sqlite_master
                    WHERE name IN ('jobs', 'sessions', 'subagents', 'old_unreadable')";
        assert_eq!(store.db.query_row(left, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        let told = store.subagent(SessionId(5), "roto").unwrap().unwrap();
        assert!(matches!(&told.entries[0].content, Content::Problem { .. }), "se dice al abrirlo");
    }
    let copy = Connection::open(dir.path().join("stardust.db.formato-9")).unwrap();
    assert_eq!((count(&copy, "jobs"), count(&copy, "sessions")), (132, 13));
}

#[test]
fn version_4_reaches_the_new_tables_in_one_go() {
    let dir = tempfile::tempdir().unwrap();
    let step = json!({ "type": "step", "id": "a", "tool": "Bash", "detail": "ls", "failed": true });
    let old = json!({
        "session": { "id": 2, "title": "Hola", "worktree": 1, "engine": {}, "status": "done",
                     "model": null, "cost_usd": 0.0, "created_at": 1 },
        "conversation": { "entries": [{ "type": "person", "text": "hola" }, step], "forgotten": 0 },
    });
    let db = Connection::open(dir.path().join("stardust.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         INSERT INTO sessions VALUES (3, 'rota');
         PRAGMA user_version = 4;",
    )
    .unwrap();
    db.execute("INSERT INTO sessions VALUES (2, ?)", [old.to_string()]).unwrap();
    let worktree = serde_json::to_string(&worktrees()[0]).unwrap();
    db.execute("INSERT INTO worktrees VALUES (1, ?)", [worktree]).unwrap();
    drop(db);
    for warnings in [1, 0] {
        let (store, saved) = open(dir.path());
        assert_eq!((saved.warnings.len(), saved.next_session), (warnings, 4));
        let talk = saved.sessions[0].transcript();
        let Content::Tool(call) = &talk.entries[1].content else { panic!("{talk:?}") };
        assert_eq!((call.kind, saved.sessions[0].now().cost_usd), (ToolKind::Run, None));
        assert_eq!(unreadable(&store.db)[0].4, b"rota");
    }
    assert!(dir.path().join("stardust.db.formato-4").exists());
}

#[test]
fn an_update_that_fails_at_any_point_leaves_everything_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    write_v9(dir.path());
    let path = dir.path().join("stardust.db");
    let before = |db: &Connection| {
        ["jobs", "sessions", "subagents", "unreadable"].map(|table| {
            let sql = format!("SELECT rowid, data FROM {table} ORDER BY rowid");
            rows(db, &sql).unwrap()
        })
    };
    let old = before(&Connection::open(&path).unwrap());
    let pages =
        |db: &Connection| db.query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0)).unwrap();
    let start = pages(&Connection::open(&path).unwrap());
    let (mut failed, mut room) = (0, start);
    loop {
        let (mut db, version) = connect(&path).unwrap();
        db.pragma_update(None, "max_page_count", room).unwrap();
        if load(&mut db, &path, version, 10).is_ok() {
            break;
        }
        drop(db);
        let db = Connection::open(&path).unwrap();
        let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!((version, pages(&db)), (9, start));
        assert!(before(&db) == old, "con {room} páginas ha cambiado algo");
        failed += 1;
        room += start / 9 + 1;
    }
    assert!(failed > 5, "ha fallado en {failed} puntos");
    let copies = fs::read_dir(dir.path()).unwrap().flatten();
    let copies = copies.filter(|file| file.file_name().to_string_lossy().contains("formato"));
    assert_eq!(copies.count(), 1, "la copia es la misma en cada intento");
}

#[test]
fn a_failed_update_says_what_happened() {
    let dir = tempfile::tempdir().unwrap();
    write_v9(dir.path());
    let path = dir.path().join("stardust.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TABLE entries (step, attempt, position, data CHECK (position < 3))")
        .unwrap();
    drop(db);
    let Err(error) = Store::open(dir.path(), 10) else { panic!("no podía guardar las entradas") };
    let failure = failure(error);
    set_lang(Lang::Es);
    let said = stardust_texts::failure(&failure);
    assert!(said.contains("siguen como estaban en") && said.contains("stardust.db: "), "{said}");
    let db = Connection::open(&path).unwrap();
    assert_eq!((count(&db, "jobs"), count(&db, "sessions")), (132, 13));
    db.execute("DROP TABLE entries", []).unwrap();
    drop(db);
    assert_eq!(open(dir.path()).1.sessions.len(), 10);
}

#[test]
fn a_copy_never_replaces_another() {
    let dir = tempfile::tempdir().unwrap();
    write_v9(dir.path());
    let named = |end: &str| dir.path().join(format!("stardust.db.formato-9{end}"));
    fs::write(named(""), "otra copia").unwrap();
    let halves = [named(".a-medias"), named(".a-medias-journal")];
    halves.iter().for_each(|half| fs::write(half, "un corte").unwrap());
    open(dir.path());
    assert_eq!(fs::read_to_string(named("")).unwrap(), "otra copia");
    assert!(!halves.iter().any(|half| half.exists()));
    let copy = Connection::open(named("-2")).unwrap();
    assert_eq!(count(&copy, "sessions"), 13);
}

#[test]
fn an_update_without_room_for_its_copy_does_not_start() {
    let dir = tempfile::tempdir().unwrap();
    write_v9(dir.path());
    fs::create_dir(dir.path().join("stardust.db.formato-9.a-medias")).unwrap();
    let Err(error) = Store::open(dir.path(), 10) else { panic!("no había copia") };
    let has = |problem: &Problem| matches!(problem, Problem::CannotCopyState);
    assert!(failure(error).has(has));
    let db = Connection::open(dir.path().join("stardust.db")).unwrap();
    assert_eq!((count(&db, "jobs"), count(&db, "sessions")), (132, 13));
}

#[test]
fn a_new_entry_writes_only_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).0;
    let mut record = session(1, 30, 5000);
    let mut job = workflow(2);
    let mut inside = talk(9, 5000);
    let wal = || fs::metadata(dir.path().join("stardust.db-wal")).unwrap().len();
    let mut save = |record: &SessionRecord, job: &Record, inside: &Transcript| {
        store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
        let before = store.db.total_changes();
        store.save([job].into_iter(), &[], &[]).unwrap();
        let inside = [(SessionId(1), "sub", inside)];
        store
            .save_sessions(([record].into_iter(), inside.into_iter(), empty()), (&[], &[]))
            .unwrap();
        (store.db.total_changes() - before, wal())
    };
    let (all, bytes) = save(&record, &job, &inside);
    assert!(all > 400 && bytes > 200_000, "{all} filas, {bytes} bytes");
    assert_eq!(save(&record, &job, &inside), (0, 0), "sin cambios no se escribe nada");

    record.write(record.transcript().adding(Content::Agent { text: "hola".into() }));
    let (rows, bytes) = save(&record, &job, &inside);
    println!("una entrada nueva: {rows} filas, {bytes} bytes");
    assert!(rows == 1 && bytes < 40_000, "{rows} filas, {bytes} bytes");

    record.transcript().saying(" y más").into_iter().for_each(|w: Write| drop(record.write(w)));
    let (rows, bytes) = save(&record, &job, &inside);
    println!("texto que crece: {rows} filas, {bytes} bytes");
    assert!(rows == 1 && bytes < 40_000, "{rows} filas, {bytes} bytes");

    assert!(inside.write(inside.adding(Content::Note { notice: Notice::Finished })).unwrap());
    assert_eq!(save(&record, &job, &inside).0, 1);

    let node = &mut job.job.nodes[0];
    let write = node.begin("otra".into(), stardust_core::ToolCall::default());
    assert!(matches!(write, Write::Entry { position: 320, .. }));
    let (rows, bytes) = save(&record, &job, &inside);
    println!("una herramienta nueva: {rows} filas, {bytes} bytes");
    assert!(rows == 3 && bytes < 80_000, "la entra, la que sale y su fase: {rows}, {bytes}");
}

#[test]
fn what_is_forgotten_in_memory_leaves_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).0;
    let mut record = session(1, 2, 60_000);
    let mut job = workflow(4);
    keep(&mut store, std::slice::from_ref(&job), std::slice::from_ref(&record));
    for _ in 0..20 {
        record.write(record.transcript().adding(Content::Agent { text: "x".repeat(60_000) }));
    }
    job.job.nodes.iter_mut().for_each(|node| node.spec.name.push('2'));
    let work = job.job.nodes[0].spec.id.clone();
    job.job.retry(&work).unwrap();
    keep(&mut store, std::slice::from_ref(&job), std::slice::from_ref(&record));
    assert_eq!(count(&store.db, "entries"), record.transcript().entries.len() as i64);
    drop(store);
    let (mut store, saved) = open(dir.path());
    assert_eq!(saved.sessions[0].transcript(), record.transcript());
    assert_eq!(json!(saved.records), json!([job]));

    store.save(empty(), &[JobId(4)], &[]).unwrap();
    let none = (empty(), empty(), empty());
    store.save_sessions(none, (&[SessionId(1)], &[WorktreeId(3)])).unwrap();
    assert!(["runs", "steps", "entries"].iter().all(|table| count(&store.db, table) == 0));
    drop(store);
    let saved = open(dir.path()).1;
    assert_eq!((saved.next_job, saved.next_session, saved.next_worktree), (5, 2, 4));
}

#[test]
fn a_session_and_a_workflow_with_the_same_number_do_not_mix() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).0;
    keep(&mut store, &[workflow(6), workflow(7)], &[session(6, 2, 5), session(7, 3, 5)]);
    store.save(empty(), &[JobId(6)], &[]).unwrap();
    store.save_sessions((empty(), empty(), empty()), (&[SessionId(7)], &[])).unwrap();
    drop(store);
    let saved = open(dir.path()).1;
    assert_eq!((saved.records.len(), saved.sessions.len()), (1, 1));
    assert_eq!(json!(saved.records), json!([workflow(7)]));
    assert_eq!(saved.sessions[0].transcript(), session(6, 2, 5).transcript());
    assert_eq!((saved.next_job, saved.next_session), (8, 8));
}

#[test]
fn a_cut_at_any_point_leaves_a_whole_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).0;
    let mut record = session(1, 3, 3000);
    keep(&mut store, &[], std::slice::from_ref(&record));
    store.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)").unwrap();
    let mut states = vec![record.transcript().clone()];
    for n in 0..6 {
        record.write(record.transcript().starting(n));
        record.write(record.transcript().adding(Content::Agent { text: "y".repeat(9000) }));
        record.write(
            record.transcript().finishing(stardust_core::run::Outcome::Done, None, n).unwrap(),
        );
        keep(&mut store, &[], std::slice::from_ref(&record));
        states.push(record.transcript().clone());
    }
    let wal = fs::read(dir.path().join("stardust.db-wal")).unwrap();
    let main = fs::read(dir.path().join("stardust.db")).unwrap();
    let mut found = vec![];
    for cut in (0..wal.len()).step_by(1777).chain([wal.len()]) {
        let after = tempfile::tempdir().unwrap();
        fs::write(after.path().join("stardust.db"), &main).unwrap();
        fs::write(after.path().join("stardust.db-wal"), &wal[..cut]).unwrap();
        let (_, saved) = open(after.path());
        assert_eq!(saved.warnings, []);
        let talk = saved.sessions[0].transcript();
        let state = states.iter().position(|state| state == talk);
        found.push(state.unwrap_or_else(|| panic!("con {cut} bytes queda a medias")));
    }
    assert!(found.is_sorted(), "{found:?}");
    found.dedup();
    assert_eq!(found, [0, 1, 2, 3, 4, 5, 6]);
}

#[test]
fn an_unreadable_row_is_set_aside_without_losing_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = open(dir.path()).0;
    let records: Vec<_> = (4..=7).map(workflow).collect();
    let sessions: Vec<_> = (1..=5).map(|id| session(id, 3, 5)).collect();
    keep(&mut store, &records, &sessions);
    let inside = talk(3, 5);
    let subagents = [(SessionId(1), "a", &inside), (SessionId(1), "b", &inside)];
    store.save_sessions((empty(), subagents.into_iter(), empty()), (&[], &[])).unwrap();
    let of = |origin: &str, number: u32, step: &str| {
        format!(
            "(SELECT id FROM steps WHERE origin = '{origin}' AND number = {number} AND step = '{step}')"
        )
    };
    let (chat, work) = (of("session", 1, "chat"), of("workflow", 4, "work"));
    let (a, b) = (of("session", 1, "a"), of("session", 1, "b"));
    store
        .db
        .execute_batch(&format!(
            "UPDATE entries SET data = x'ff00' WHERE step = {chat} AND position = 2;
             DELETE FROM entries WHERE step = {chat} AND position IN (4, 5);
             INSERT INTO entries VALUES ({chat}, 1, 99999999, 'lejos');
             UPDATE entries SET data = '{{' WHERE step = {work} AND position = 1;
             UPDATE entries SET data = 'no' WHERE step = {a} AND position = 0;
             UPDATE steps SET data = 'roto' WHERE id = {b};
             UPDATE runs SET data = 'sin sentido' WHERE origin = 'session' AND number = 2;
             UPDATE steps SET data = 'mal' WHERE origin = 'session' AND number = 3;
             DELETE FROM runs WHERE origin = 'session' AND number = 5;
             UPDATE steps SET data = '[]' WHERE origin = 'workflow' AND number = 7
                 AND step = 'check';"
        ))
        .unwrap();
    drop(store);
    let mut before = None;
    for warnings in [6, 0] {
        let (store, saved) = open(dir.path());
        assert_eq!(saved.warnings.len(), warnings, "{:?}", saved.warnings);
        let ids: Vec<_> = saved.sessions.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, [1, 4]);
        assert_eq!(json!(saved.records[1..]), json!(records[1..3]));
        let (new, old) = (saved.sessions[0].transcript(), sessions[0].transcript());
        assert_eq!((new.first, &new.turns, new.next()), (old.first, &old.turns, old.next()));
        for (at, (new, old)) in new.entries.iter().zip(&old.entries).enumerate() {
            assert_eq!(new == old, ![2, 4, 5].contains(&at), "{at}");
        }
        let steps = [&saved.records[0], &records[0]].map(|r| &r.job.nodes[0].steps);
        for (at, (new, old)) in steps[0].iter().zip(steps[1]).enumerate() {
            assert_eq!(new == old, at != 1, "{at}");
        }
        assert_eq!((saved.next_job, saved.next_session), (8, 6), "siguen ocupados");
        let first = store.subagent(SessionId(1), "a").unwrap().unwrap();
        assert!(first.entries.iter().skip(1).eq(inside.entries.iter().skip(1)));
        assert_eq!(store.subagent(SessionId(1), "b").unwrap().unwrap().entries.len(), 1);
        let aside = unreadable(&store.db);
        for session in [&sessions[1], &sessions[2], &sessions[4]] {
            let own = |row: &&(String, i64, _, Option<i64>, _)| {
                row.0 == "session" && row.1 == i64::from(session.id.0) && row.3.is_some()
            };
            let whole = aside.iter().filter(own).map(|row| &row.4[..]);
            let entries = &session.transcript().entries;
            let entries: Vec<_> =
                entries.iter().map(|entry| serde_json::to_vec(entry).unwrap()).collect();
            assert!(whole.eq(entries.iter().map(|entry| &entry[..])), "su conversación, entera");
        }
        for (step, position, data) in [
            (Some("chat"), Some(2), &[0xff, 0][..]),
            (Some("chat"), Some(99_999_999), b"lejos"),
            (Some("a"), Some(0), b"no"),
            (Some("b"), None, b"roto"),
            (None, None, b"sin sentido"),
            (Some("chat"), None, b"mal"),
        ] {
            let row = aside.iter().find(|row| row.4 == data).unwrap();
            assert_eq!((row.2.as_deref(), row.3), (step, position));
        }
        assert!(before.replace(aside.clone()).is_none_or(|before| before == aside));
    }
}
