use std::path::Path;

use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use stardust_core::{
    Engine, Failure, JobId, Problem, SessionId,
    run::{Run, Transcript},
};
use stardust_runtime::problem::failure;
use stardust_texts::t;

use crate::{
    chat::SessionRecord,
    store::{
        Record,
        runs::{self, FAR, TABLES},
    },
};

pub const OLD: &str = "
    CREATE TABLE IF NOT EXISTS jobs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS unreadable (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
    CREATE TABLE IF NOT EXISTS subagents (
        session INTEGER NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY (session, id));";

#[derive(Deserialize)]
struct Session {
    run: Run,
    transcript: Transcript,
    #[serde(default)]
    resume: Option<String>,
    #[serde(default)]
    accepted: Option<Engine>,
}

pub fn read_session(json: &[u8]) -> Option<SessionRecord> {
    let Session { mut run, transcript, resume, accepted } = serde_json::from_slice(json).ok()?;
    let inside = run.steps().iter().filter(|step| step.info.parent.is_some());
    let inside: Vec<_> = inside.map(|step| step.info.id.clone()).collect();
    inside.iter().for_each(|step| run.forget(step));
    let mut record = SessionRecord::of(run, resume, accepted).filter(|_| transcript.first < FAR)?;
    record.load(transcript);
    Some(record)
}

pub fn session_json(record: &SessionRecord) -> serde_json::Result<String> {
    let SessionRecord { run, resume, accepted, .. } = record;
    let transcript = record.transcript();
    serde_json::to_string(&json!({
        "run": run, "transcript": transcript, "resume": resume, "accepted": accepted,
    }))
}

pub fn split(db: &Connection, path: &Path, version: u32) -> Result<Vec<Failure>> {
    db.execute_batch("ALTER TABLE unreadable RENAME TO old_unreadable")?;
    db.execute_batch(TABLES)?;
    db.execute_batch(
        "INSERT INTO unreadable (origin, number, data)
         SELECT 'workflow', id, data FROM old_unreadable ORDER BY id;
         DROP TABLE old_unreadable;",
    )?;
    let mut warnings = vec![];
    for row in rows(db, "SELECT id FROM jobs ORDER BY id")? {
        let data = data(db, "SELECT data FROM jobs WHERE id = ?", row)?;
        match parse_record(row, &data, version) {
            Ok(record) => runs::save_workflow(db, &record)?,
            Err(e) => {
                db.execute(
                    "INSERT INTO unreadable (format, origin, number, data)
                     SELECT ?, 'workflow', id, data FROM jobs WHERE id = ?",
                    params![version, row],
                )?;
                let (job, cause) = (JobId(row as u32), failure(e));
                warnings.push(Problem::UnreadableJob { job, path: path.into(), cause }.into());
            }
        }
    }
    for row in rows(db, "SELECT id FROM sessions ORDER BY id")? {
        let data = data(db, "SELECT data FROM sessions WHERE id = ?", row)?;
        match read_session(&data).filter(|record| i64::from(record.id.0) == row) {
            Some(record) => runs::save_session(db, &record)?,
            None => {
                db.execute(
                    "INSERT INTO unreadable (format, origin, number, data)
                     SELECT ?, 'session', id, data FROM sessions WHERE id = ?",
                    params![version, row],
                )?;
                let session = SessionId(row as u32);
                warnings.push(Problem::UnreadableSession { session }.into());
            }
        }
    }
    for row in rows(db, "SELECT rowid FROM subagents ORDER BY rowid")? {
        let name_sql = "SELECT session, id FROM subagents WHERE rowid = ?";
        let name = |r: &rusqlite::Row| Ok((r.get(0)?, r.get::<_, String>(1).ok()));
        let (session, id): (i64, _) = db.query_row(name_sql, [row], name)?;
        let data = data(db, "SELECT data FROM subagents WHERE rowid = ?", row)?;
        let talk = serde_json::from_slice(&data).ok().filter(|talk: &Transcript| talk.first < FAR);
        match (id, talk) {
            (Some(id), Some(talk)) => runs::save_subagent(db, session, &id, &talk)?,
            (id, _) => {
                db.execute(
                    "INSERT INTO unreadable (format, origin, number, parent, step, data)
                     SELECT ?, 'session', session, 'chat', id, data FROM subagents
                     WHERE rowid = ?",
                    params![version, row],
                )?;
                if let Some(id) = id {
                    runs::save_unread_subagent(db, session, &id)?;
                }
                let session = SessionId(session as u32);
                let lost = t!(daemon.unreadable_subagent, session = session);
                warnings.push(Failure::other(lost));
            }
        }
    }
    db.execute_batch("DROP TABLE jobs; DROP TABLE sessions; DROP TABLE subagents;")?;
    Ok(warnings)
}

fn rows(db: &Connection, sql: &str) -> Result<Vec<i64>> {
    let mut query = db.prepare(sql)?;
    let ids = query.query_map([], |r| r.get(0))?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

fn data(db: &Connection, sql: &str, row: i64) -> Result<Vec<u8>> {
    let read = |r: &rusqlite::Row| Ok(r.get_ref(0)?.as_bytes().unwrap_or_default().to_vec());
    Ok(db.prepare_cached(sql)?.query_row([row], read)?)
}

fn parse_record(id: i64, data: &[u8], version: u32) -> Result<Record> {
    let mut value: Value = serde_json::from_slice(data)?;
    if version < 3
        && let Some(record) = value.as_object_mut()
        && let Some(job) = record.remove("workflow")
    {
        record.insert("job".into(), job);
    }
    if version < 2
        && let Some(nodes) = value.pointer_mut("/job/nodes").and_then(Value::as_array_mut)
    {
        for kind in nodes.iter_mut().filter_map(|n| n.get_mut("kind")?.as_object_mut()) {
            if let Some(model) = kind.remove("model") {
                kind.insert("engine".into(), json!({ "backend": "claude", "model": model }));
            }
        }
    }
    if version < 4
        && let Some(nodes) = value.pointer_mut("/job/nodes").and_then(Value::as_array_mut)
    {
        nodes.iter_mut().for_each(super::node_error);
    }
    if version < 5
        && let Some(nodes) = value.pointer_mut("/job/nodes").and_then(Value::as_array_mut)
    {
        for node in nodes {
            node["steps"].as_array_mut().into_iter().flatten().for_each(super::step_kind);
        }
    }
    if version < 6
        && let Some(delivered) = value["job"].as_object_mut().and_then(|j| j.remove("delivered"))
    {
        value["delivered"] = delivered;
    }
    if version < 8
        && let Some(nodes) = value.pointer_mut("/job/nodes").and_then(Value::as_array_mut)
    {
        for node in nodes {
            super::unknown(node, &["tokens", "cost_usd", "past_cost_usd"]);
            node["steps"].as_array_mut().into_iter().flatten().for_each(super::tool_call);
        }
    }
    let record: Record = serde_json::from_value(value)?;
    ensure!(i64::from(record.job.id.0) == id, Problem::WrongId);
    let mut names: Vec<_> = record.job.nodes.iter().map(|node| &node.spec.id).collect();
    names.sort_unstable();
    names.dedup();
    let fits = record.job.nodes.iter().all(|node| node.dropped < FAR);
    ensure!(names.len() == record.job.nodes.len() && fits, "las fases no son válidas");
    Ok(record)
}
