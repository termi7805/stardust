use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use stardust_core::{
    Failure, Node, Problem, SessionId, ToolCall, ToolEnd, ToolStep,
    run::{Content, Entry, Id, RunId, Transcript},
};
use stardust_texts::t;

use super::{ExternalRecord, Record, SCHEMA};
use crate::chat::SessionRecord;

pub const MAX_SUBAGENTS: u32 = 50;
pub const FAR: u64 = 1 << 62;
const MAX_HOLE: u64 = 10_000;
const ONLY: u32 = 1;

pub const SESSION: &str = "session";
pub const WORKFLOW: &str = "workflow";
pub const EXTERNAL: &str = "external";
const CHAT: &str = "chat";

pub const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS runs (
        origin TEXT NOT NULL, number INTEGER NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (origin, number));
    CREATE TABLE IF NOT EXISTS steps (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        origin TEXT NOT NULL, number INTEGER NOT NULL, parent TEXT NOT NULL, step TEXT NOT NULL,
        place INTEGER NOT NULL, data TEXT NOT NULL,
        UNIQUE (origin, number, parent, step));
    CREATE TABLE IF NOT EXISTS entries (
        step INTEGER NOT NULL, attempt INTEGER NOT NULL, position INTEGER NOT NULL,
        data TEXT NOT NULL,
        PRIMARY KEY (step, attempt, position));
    CREATE TABLE IF NOT EXISTS unreadable (
        id INTEGER PRIMARY KEY, format INTEGER,
        origin TEXT NOT NULL, number INTEGER NOT NULL,
        parent TEXT, step TEXT, attempt INTEGER, position INTEGER, data NOT NULL);";

pub type Key = (&'static str, i64);

#[derive(Clone, Copy)]
struct Name<'a> {
    run: Key,
    parent: &'a str,
    step: &'a str,
}

struct Row {
    id: i64,
    data: Vec<u8>,
}

pub struct Found<T> {
    pub record: T,
    pub lost: usize,
}

pub fn numbers(db: &Connection, origin: &str) -> Result<Vec<i64>> {
    let mut query = db.prepare(
        "SELECT number FROM runs WHERE origin = ?1
         UNION SELECT number FROM steps WHERE origin = ?1 AND parent = '' ORDER BY number",
    )?;
    let numbers = query.query_map([origin], |r| r.get(0))?;
    Ok(numbers.collect::<rusqlite::Result<_>>()?)
}

pub fn next(db: &Connection, origin: &str, last: &str) -> Result<u32> {
    let sql = "SELECT 1 + coalesce(max(number), 0) FROM
         (SELECT number FROM runs WHERE origin = ?1
          UNION ALL SELECT number FROM steps WHERE origin = ?1
          UNION ALL SELECT number FROM unreadable WHERE origin = ?1
          UNION ALL SELECT CAST(value AS INTEGER) FROM settings WHERE key = ?2)
         WHERE number BETWEEN 0 AND 4294967294";
    Ok(db.query_row(sql, [origin, last], |r| r.get(0))?)
}

pub fn save_session(db: &Connection, record: &SessionRecord) -> Result<()> {
    let run = (SESSION, record.id.0.into());
    let (head, step) = record.rows()?;
    save_run(db, run, &head.to_string())?;
    let id = save_step(db, Name { run, parent: "", step: CHAT }, 0, &step.to_string())?;
    let talk = record.transcript();
    save_entries(db, (id, ONLY), talk.first, &talk.entries)
}

pub fn save_subagent(
    db: &Connection,
    session: i64,
    step: &str,
    transcript: &Transcript,
) -> Result<()> {
    let run = (SESSION, session);
    let place: i64 = db
        .prepare_cached(
            "SELECT coalesce(max(place + (step <> ?3)), 0) FROM steps
             WHERE origin = ?1 AND number = ?2 AND parent = 'chat'",
        )?
        .query_row(params![run.0, run.1, step], |r| r.get(0))?;
    let head = serde_json::to_string(&transcript.head())?;
    let id = save_step(db, Name { run, parent: CHAT, step }, place, &head)?;
    save_entries(db, (id, ONLY), transcript.first, &transcript.entries)
}

pub fn save_unread_subagent(db: &Connection, session: i64, step: &str) -> Result<Transcript> {
    let entries = [unread_entry(0)].into();
    let transcript = Transcript { entries, ..Transcript::default() };
    save_subagent(db, session, step, &transcript)?;
    Ok(transcript)
}

pub fn forget_old_subagents(db: &Connection, session: i64) -> Result<()> {
    let old = "SELECT id FROM steps WHERE origin = ? AND number = ? AND parent = 'chat'
               ORDER BY place DESC LIMIT -1 OFFSET ?";
    let old = ids(db, old, params![SESSION, session, MAX_SUBAGENTS])?;
    old.into_iter().try_for_each(|id| delete_step(db, id))
}

pub fn save_workflow(db: &Connection, record: &Record) -> Result<()> {
    let run = (WORKFLOW, record.job.id.0.into());
    let mut head = serde_json::to_value(record)?;
    let nodes = head.pointer_mut("/job/nodes").context("un workflow sin fases")?;
    let nodes = std::mem::replace(nodes, json!([]));
    save_run(db, run, &head.to_string())?;
    let nodes = nodes.as_array().into_iter().flatten().cloned();
    let mut kept = vec![];
    for ((mut value, node), place) in nodes.zip(&record.job.nodes).zip(0..) {
        value["steps"] = json!([]);
        let name = Name { run, parent: "", step: node.spec.id.as_str() };
        let id = save_step(db, name, place, &value.to_string())?;
        save_entries(db, (id, node.attempt), node.dropped, &node.steps)?;
        kept.push(id);
    }
    let all = "SELECT id FROM steps WHERE origin = ? AND number = ?";
    let gone = ids(db, all, params![run.0, run.1])?.into_iter().filter(|id| !kept.contains(id));
    gone.into_iter().try_for_each(|id| delete_step(db, id))
}

pub fn save_external(
    db: &Connection,
    record: &ExternalRecord,
    talks: &[(Id, u32, &Transcript)],
) -> Result<()> {
    let RunId::External(number) = record.run.id() else { return Ok(()) };
    let run = (EXTERNAL, number.into());
    save_run(db, run, &serde_json::to_string(record)?)?;
    for (step, attempt, talk) in talks {
        let step = &talk_name(step, *attempt);
        let head = serde_json::to_string(&talk.head())?;
        let id = save_step(db, Name { run, parent: "", step }, 0, &head)?;
        save_entries(db, (id, *attempt), talk.first, &talk.entries)?;
    }
    Ok(())
}

fn talk_name(step: &Id, attempt: u32) -> String {
    format!("{attempt}:{step}")
}

pub fn load_external(db: &Connection, number: i64) -> Result<Option<ExternalRecord>> {
    let record: Option<ExternalRecord> =
        serde_json::from_slice(&head(db, (EXTERNAL, number))?).ok();
    let own = |id| matches!(id, RunId::External(id) if i64::from(id) == number);
    Ok(record.filter(|record| own(record.run.id())))
}

pub fn load_external_talk(
    db: &Connection,
    number: u32,
    step_id: &Id,
    attempt: u32,
) -> Result<Transcript> {
    let run = (EXTERNAL, number.into());
    let name = &talk_name(step_id, attempt);
    let Some(step) = step(db, Name { run, parent: "", step: name })? else {
        return Ok(Transcript::default());
    };
    let head = serde_json::from_slice(&step.data).ok();
    let Some(head) = head.filter(|head: &Transcript| head.first < FAR) else {
        set_aside_step(db, step.id)?;
        return Ok(Transcript::default());
    };
    let (entries, lost) = entries(db, (step.id, attempt), head.first, unread_entry)?;
    if lost > 0 {
        let run = RunId::External(number);
        eprintln!("stardustd: {}", stardust_texts::failure(&lost_entries(&run, lost)));
    }
    Ok(Transcript { entries, ..head })
}

pub fn delete(db: &Connection, run: Key) -> Result<()> {
    let all = "SELECT id FROM steps WHERE origin = ? AND number = ?";
    ids(db, all, params![run.0, run.1])?.into_iter().try_for_each(|id| delete_step(db, id))?;
    db.execute("DELETE FROM runs WHERE origin = ? AND number = ?", params![run.0, run.1])?;
    Ok(())
}

pub fn load_session(db: &Connection, number: i64) -> Result<Option<Found<SessionRecord>>> {
    let run = (SESSION, number);
    let head = head(db, run)?;
    let Some(step) = step(db, Name { run, parent: "", step: CHAT })? else { return Ok(None) };
    let valid = |(record, talk): &(SessionRecord, Transcript)| {
        i64::from(record.id.0) == number && talk.first < FAR
    };
    let Some((mut record, mut talk)) = SessionRecord::read(&head, &step.data).filter(valid) else {
        return Ok(None);
    };
    let lost;
    (talk.entries, lost) = entries(db, (step.id, ONLY), talk.first, unread_entry)?;
    record.load(talk);
    Ok(Some(Found { record, lost }))
}

pub fn load_workflow(db: &Connection, number: i64) -> Result<Result<Found<Record>>> {
    let run = (WORKFLOW, number);
    let head = head(db, run)?;
    let sql = "SELECT id, data FROM steps WHERE origin = ? AND number = ? ORDER BY place";
    let mut query = db.prepare_cached(sql)?;
    let steps = query.query_map(params![run.0, run.1], row)?;
    let steps = steps.collect::<rusqlite::Result<Vec<_>>>()?;
    let read = || -> Result<_> {
        let record: Record = serde_json::from_slice(&head)?;
        ensure!(i64::from(record.job.id.0) == number, Problem::WrongId);
        let nodes = steps.iter().map(|step| Ok((step.id, serde_json::from_slice(&step.data)?)));
        let nodes = nodes.collect::<Result<Vec<(i64, Node)>>>()?;
        ensure!(nodes.iter().all(|(_, node)| node.dropped < FAR), "las fases no son válidas");
        Ok((record, nodes))
    };
    let (mut record, nodes) = match read() {
        Ok(read) => read,
        Err(e) => return Ok(Err(e)),
    };
    let mut lost = 0;
    for (id, mut node) in nodes {
        let (steps, bad) = entries(db, (id, node.attempt), node.dropped, unread_tool)?;
        node.steps = steps;
        lost += bad;
        record.job.nodes.push(node);
    }
    Ok(Ok(Found { record, lost }))
}

pub fn load_subagent(db: &Connection, session: SessionId, id: &str) -> Result<Option<Transcript>> {
    let run = (SESSION, session.0.into());
    let Some(step) = step(db, Name { run, parent: CHAT, step: id })? else { return Ok(None) };
    let head = serde_json::from_slice(&step.data).ok();
    let Some(head) = head.filter(|head: &Transcript| head.first < FAR) else {
        set_aside_step(db, step.id)?;
        return save_unread_subagent(db, run.1, id).map(Some);
    };
    let (entries, lost) = entries(db, (step.id, ONLY), head.first, unread_entry)?;
    if lost > 0 {
        eprintln!("stardustd: {}", stardust_texts::failure(&lost_entries(&session, lost)));
    }
    Ok(Some(Transcript { entries, ..head }))
}

pub fn lost_entries(run: &dyn std::fmt::Display, count: usize) -> Failure {
    Failure::other(t!(daemon.unreadable_entries, run = run, count = count))
}

pub fn set_aside(db: &Connection, run: Key) -> Result<()> {
    db.execute(
        "INSERT INTO unreadable (format, origin, number, data)
         SELECT ?, origin, number, data FROM runs WHERE origin = ? AND number = ?",
        params![SCHEMA, run.0, run.1],
    )?;
    let all = "SELECT id FROM steps WHERE origin = ? AND number = ? ORDER BY parent, place";
    ids(db, all, params![run.0, run.1])?.into_iter().try_for_each(|id| set_aside_step(db, id))?;
    delete(db, run)
}

fn set_aside_step(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "INSERT INTO unreadable (format, origin, number, parent, step, data)
         SELECT ?, origin, number, parent, step, data FROM steps WHERE id = ?",
        params![SCHEMA, id],
    )?;
    db.execute(
        "INSERT INTO unreadable (format, origin, number, parent, step, attempt, position, data)
         SELECT ?1, s.origin, s.number, s.parent, s.step, e.attempt, e.position, e.data
         FROM entries e JOIN steps s ON s.id = e.step WHERE e.step = ?2
         ORDER BY e.attempt, e.position",
        params![SCHEMA, id],
    )?;
    delete_step(db, id)
}

fn set_aside_entry(db: &Connection, (step, attempt): (i64, u32), position: i64) -> Result<()> {
    db.execute(
        "INSERT INTO unreadable (format, origin, number, parent, step, attempt, position, data)
         SELECT ?1, s.origin, s.number, s.parent, s.step, e.attempt, e.position, e.data
         FROM entries e JOIN steps s ON s.id = e.step
         WHERE e.step = ?2 AND e.attempt = ?3 AND e.position = ?4",
        params![SCHEMA, step, attempt, position],
    )?;
    db.execute(
        "DELETE FROM entries WHERE step = ? AND attempt = ? AND position = ?",
        params![step, attempt, position],
    )?;
    Ok(())
}

fn save_run(db: &Connection, run: Key, data: &str) -> Result<()> {
    db.prepare_cached(
        "INSERT INTO runs VALUES (?, ?, ?) ON CONFLICT (origin, number)
         DO UPDATE SET data = excluded.data WHERE data IS NOT excluded.data",
    )?
    .execute(params![run.0, run.1, data])?;
    Ok(())
}

fn save_step(db: &Connection, name: Name, place: i64, data: &str) -> Result<i64> {
    if let Some(step) = step(db, name)? {
        db.prepare_cached(
            "UPDATE steps SET place = ?2, data = ?3
             WHERE id = ?1 AND (place IS NOT ?2 OR data IS NOT ?3)",
        )?
        .execute(params![step.id, place, data])?;
        return Ok(step.id);
    }
    let Name { run, parent, step } = name;
    db.prepare_cached(
        "INSERT INTO steps (origin, number, parent, step, place, data) VALUES (?, ?, ?, ?, ?, ?)",
    )?
    .execute(params![run.0, run.1, parent, step, place, data])?;
    Ok(db.last_insert_rowid())
}

fn save_entries<'a, T: Serialize + 'a>(
    db: &Connection,
    (step, attempt): (i64, u32),
    first: u64,
    entries: impl IntoIterator<Item = &'a T>,
) -> Result<()> {
    let first = i64::try_from(first)?;
    let mut next = first;
    let mut put = db.prepare_cached(
        "INSERT INTO entries VALUES (?, ?, ?, ?) ON CONFLICT (step, attempt, position)
         DO UPDATE SET data = excluded.data WHERE data IS NOT excluded.data",
    )?;
    for entry in entries {
        put.execute(params![step, attempt, next, serde_json::to_string(entry)?])?;
        next += 1;
    }
    db.prepare_cached(
        "DELETE FROM entries
         WHERE step = ?1 AND NOT (attempt = ?2 AND position >= ?3 AND position < ?4)",
    )?
    .execute(params![step, attempt, first, next])?;
    Ok(())
}

fn entries<T: Serialize + DeserializeOwned, All: FromIterator<T>>(
    db: &Connection,
    (step, attempt): (i64, u32),
    first: u64,
    unread: impl Fn(u64) -> T,
) -> Result<(All, usize)> {
    let sql = "SELECT position, data FROM entries WHERE step = ? AND attempt = ? ORDER BY position";
    let mut query = db.prepare_cached(sql)?;
    let mut rows = query.query(params![step, attempt])?;
    let (mut all, mut bad, mut holes) = (vec![], vec![], vec![]);
    while let Some(row) = rows.next()? {
        let position: i64 = row.get(0)?;
        let next = first + all.len() as u64;
        let ahead = u64::try_from(position).ok().and_then(|at| at.checked_sub(next));
        let Some(missing) = ahead.filter(|missing| *missing <= MAX_HOLE) else {
            bad.push(position);
            continue;
        };
        for at in next..next + missing {
            holes.push(at);
            all.push(unread(at));
        }
        match serde_json::from_slice(row.get_ref(1)?.as_bytes().unwrap_or_default()) {
            Ok(entry) => all.push(entry),
            Err(_) => {
                bad.push(position);
                holes.push(position as u64);
                all.push(unread(position as u64));
            }
        }
    }
    drop(rows);
    for position in &bad {
        set_aside_entry(db, (step, attempt), *position)?;
    }
    for at in &holes {
        let data = serde_json::to_string(&all[(at - first) as usize])?;
        db.execute(
            "INSERT INTO entries VALUES (?, ?, ?, ?)",
            params![step, attempt, *at as i64, data],
        )?;
    }
    let lost = holes.len().max(bad.len());
    Ok((all.into_iter().collect(), lost))
}

fn unread_entry(position: u64) -> Entry {
    let failure = Failure::other(t!(daemon.unreadable_entry));
    Entry { id: Id::from(position), content: Content::Problem { failure } }
}

fn unread_tool(position: u64) -> ToolStep {
    let ended = Some(ToolEnd { at: None, failed: true });
    let call = ToolCall { tool: "?".into(), ended, ..ToolCall::default() };
    ToolStep { id: position.to_string(), call, spent: None }
}

fn head(db: &Connection, run: Key) -> Result<Vec<u8>> {
    let sql = "SELECT 0, data FROM runs WHERE origin = ? AND number = ?";
    let head = db.prepare_cached(sql)?.query_row(params![run.0, run.1], row).optional()?;
    Ok(head.map(|head| head.data).unwrap_or_default())
}

fn step(db: &Connection, Name { run, parent, step }: Name) -> Result<Option<Row>> {
    let sql = "SELECT id, data FROM steps
               WHERE origin = ? AND number = ? AND parent = ? AND step = ?";
    let mut query = db.prepare_cached(sql)?;
    Ok(query.query_row(params![run.0, run.1, parent, step], row).optional()?)
}

fn row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let data = r.get_ref(1)?.as_bytes().unwrap_or_default().to_vec();
    Ok(Row { id: r.get(0)?, data })
}

fn ids(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<i64>> {
    let mut query = db.prepare_cached(sql)?;
    let ids = query.query_map(params, |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

fn delete_step(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM entries WHERE step = ?", [id])?;
    db.execute("DELETE FROM steps WHERE id = ?", [id])?;
    Ok(())
}
