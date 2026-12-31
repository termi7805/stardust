use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, ErrorCode, params};
use serde::{Deserialize, Serialize};
use stardust_core::{
    Event, Failure, Job, JobId, NodeId, PermissionMode, Problem, Project, ProjectDefaults,
    ProjectId, SecurityDefault, SessionId, Worktree, WorktreeId,
    protocol::AgentCommands,
    run::{Id, Report, Run, RunId, Transcript},
    watch::Group,
};

use stardust_runtime::problem::{Because, failure};
use stardust_texts::t;

use self::runs::{EXTERNAL, Found, SESSION, WORKFLOW};
use crate::{chat::SessionRecord, config};

mod copy;
mod migrate;
mod runs;
#[cfg(test)]
mod runs_tests;
#[cfg(test)]
mod sample;

const MAX_EVENTS: u64 = 5000;
const SCHEMA: u32 = 10;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub job: Job,
    pub base: Option<String>,
    pub node_bases: BTreeMap<NodeId, String>,
    #[serde(default)]
    pub logs: BTreeMap<NodeId, Vec<Segment>>,
    #[serde(default)]
    pub asked: BTreeMap<NodeId, Vec<Vec<String>>>,
    #[serde(default)]
    pub discarding: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub resumed: BTreeMap<NodeId, Resumed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resumed {
    pub base: String,
    pub commit: String,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExternalRecord {
    pub run: Run,
    pub key: [u8; 32],
    pub touched_at: u64,
    pub written: u64,
}

pub struct Kept<'a> {
    pub record: &'a ExternalRecord,
    pub talks: Vec<(Id, u32, &'a Transcript)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub title: Option<String>,
    pub path: PathBuf,
    pub lines: u64,
}

pub struct Store {
    db: Connection,
    _lock: std::fs::File,
}

pub struct Saved {
    pub records: Vec<Record>,
    pub sessions: Vec<SessionRecord>,
    pub worktrees: Vec<Worktree>,
    pub projects: Vec<Project>,
    pub externals: Vec<ExternalRecord>,
    pub watched: Vec<Group>,
    pub events: Vec<Event>,
    pub commands: Vec<AgentCommands>,
    pub security: SecurityDefault,
    pub permission_mode: PermissionMode,
    pub next_job: u32,
    pub next_session: u32,
    pub next_worktree: u32,
    pub next_external: u32,
    pub next_event: u64,
    pub warnings: Vec<Failure>,
}

impl Store {
    pub fn open(dir: &Path, recent_events: usize) -> Result<(Self, Saved)> {
        stardust_system::private_dir(dir)?;
        let lock = config::lock(&dir.join("lock"))?;
        let path = dir.join("stardust.db");
        let (db, saved) = match open_db(&path, recent_events) {
            Ok(found) => found,
            Err(e) if is_unusable(&e) => {
                let aside = set_aside(&path)?;
                let (db, mut saved) = open_db(&path, recent_events)?;
                let cause = failure(e);
                saved.warnings.push(Problem::StateSetAside { path: aside.into(), cause }.into());
                (db, saved)
            }
            Err(e) => return Err(e),
        };
        Ok((Self { db, _lock: lock }, saved))
    }

    pub fn save<'a>(
        &mut self,
        records: impl Iterator<Item = &'a Record>,
        discarded: &[JobId],
        events: &[Event],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for r in records {
            runs::save_workflow(&tx, r)?;
        }
        for id in discarded {
            runs::delete(&tx, (WORKFLOW, id.0.into()))?;
            remember(&tx, "last_discarded", id.0)?;
        }
        for e in events {
            tx.prepare_cached("INSERT INTO events VALUES (?, ?)")?
                .execute(params![e.seq as i64, serde_json::to_string(e)?])?;
        }
        if let Some(last) = events.last() {
            let oldest = last.seq.saturating_sub(MAX_EVENTS) as i64;
            tx.prepare_cached("DELETE FROM events WHERE seq <= ?")?.execute([oldest])?;
        }
        Ok(tx.commit()?)
    }

    pub fn add_project(&mut self, name: String, repo: PathBuf, at: u64) -> Result<Project> {
        let path = repo.to_str().because(Problem::BadPathText)?;
        self.db.execute(
            "INSERT INTO projects (name, repo, created_at) VALUES (?, ?, ?)",
            params![name, path, at as i64],
        )?;
        let id = ProjectId(u32::try_from(self.db.last_insert_rowid())?);
        Ok(Project { id, name, repo, created_at: at, defaults: ProjectDefaults::default() })
    }

    pub fn update_project(&mut self, project: &Project) -> Result<()> {
        self.db.execute(
            "UPDATE projects SET name = ?, defaults = ? WHERE id = ?",
            params![project.name, serde_json::to_string(&project.defaults)?, project.id.0],
        )?;
        Ok(())
    }

    pub fn remove_project(&mut self, id: ProjectId) -> Result<()> {
        self.db.execute("DELETE FROM projects WHERE id = ?", [id.0])?;
        Ok(())
    }

    pub fn save_commands(&mut self, commands: &[AgentCommands]) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO settings VALUES ('commands', ?)",
            [serde_json::to_string(commands)?],
        )?;
        Ok(())
    }

    pub fn save_security(&mut self, security: SecurityDefault) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO settings VALUES ('security', ?)",
            [serde_json::to_string(&security)?],
        )?;
        Ok(())
    }

    pub fn save_permission_mode(&mut self, mode: PermissionMode) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO settings VALUES ('permission_mode', ?)",
            [serde_json::to_string(&mode)?],
        )?;
        Ok(())
    }

    pub fn save_sessions<'a>(
        &mut self,
        (sessions, subagents, worktrees): (
            impl Iterator<Item = &'a SessionRecord>,
            impl Iterator<Item = (SessionId, &'a str, &'a Transcript)>,
            impl Iterator<Item = &'a Worktree>,
        ),
        (removed, gone): (&[SessionId], &[WorktreeId]),
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for r in sessions {
            runs::save_session(&tx, r)?;
        }
        for (session, id, transcript) in subagents {
            runs::save_subagent(&tx, session.0.into(), id, transcript)?;
            runs::forget_old_subagents(&tx, session.0.into())?;
        }
        for w in worktrees {
            tx.prepare_cached("INSERT OR REPLACE INTO worktrees VALUES (?, ?)")?
                .execute(params![w.id.0, serde_json::to_string(w)?])?;
        }
        for id in removed {
            runs::delete(&tx, (SESSION, id.0.into()))?;
            remember(&tx, "last_session", id.0)?;
        }
        for id in gone {
            tx.execute("DELETE FROM worktrees WHERE id = ?", [id.0])?;
            remember(&tx, "last_worktree", id.0)?;
        }
        Ok(tx.commit()?)
    }

    pub fn save_externals(&mut self, kept: Vec<Kept>, removed: &[u32]) -> Result<()> {
        let tx = self.db.transaction()?;
        for Kept { record, talks } in kept {
            runs::save_external(&tx, record, &talks)?;
        }
        for id in removed {
            runs::delete(&tx, (EXTERNAL, (*id).into()))?;
            remember(&tx, "last_external", *id)?;
        }
        Ok(tx.commit()?)
    }

    pub fn save_watched<'a>(
        &mut self,
        groups: impl Iterator<Item = &'a Group>,
        removed: &[u32],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for group in groups {
            tx.prepare_cached("INSERT OR REPLACE INTO watched VALUES (?, ?)")?
                .execute(params![group.id, serde_json::to_string(group)?])?;
        }
        for id in removed {
            tx.execute("DELETE FROM watched WHERE id = ?", [id])?;
        }
        Ok(tx.commit()?)
    }

    pub fn external_talk(&self, id: u32, step: &Id, attempt: u32) -> Result<Transcript> {
        let tx = self.db.unchecked_transaction()?;
        let found = runs::load_external_talk(&tx, id, step, attempt)?;
        tx.commit()?;
        Ok(found)
    }

    pub fn subagent(&self, session: SessionId, id: &str) -> Result<Option<Transcript>> {
        let tx = self.db.unchecked_transaction()?;
        let found = runs::load_subagent(&tx, session, id)?;
        tx.commit()?;
        Ok(found)
    }
}

fn remember(db: &Connection, key: &str, last: u32) -> Result<()> {
    db.execute(
        "INSERT INTO settings VALUES (?1, ?2) ON CONFLICT (key)
         DO UPDATE SET value = max(CAST(value AS INTEGER), ?2)",
        params![key, last],
    )?;
    Ok(())
}

fn is_unusable(e: &anyhow::Error) -> bool {
    let code = e.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code);
    matches!(e.downcast_ref(), Some(Problem::NewerState { .. }))
        || matches!(code, Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt))
}

fn set_aside(path: &Path) -> Result<PathBuf> {
    let suffixed = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        PathBuf::from(name)
    };
    let mut n = 1;
    while suffixed(&format!(".apartado-{n}")).exists() {
        n += 1;
    }
    let aside = format!(".apartado-{n}");
    for extra in ["-wal", "-shm"] {
        if suffixed(extra).exists() {
            std::fs::rename(suffixed(extra), suffixed(&format!("{aside}{extra}")))?;
        }
    }
    std::fs::rename(path, suffixed(&aside))?;
    Ok(suffixed(&aside))
}

fn open_db(path: &Path, recent_events: usize) -> Result<(Connection, Saved)> {
    let (mut db, version) = connect(path)?;
    let saved = match load(&mut db, path, version, recent_events) {
        Err(e) if (1..SCHEMA).contains(&version) && !is_unusable(&e) => {
            Err(e).because(Problem::CannotUpdateState { path: path.into() })?
        }
        loaded => loaded?,
    };
    Ok((db, saved))
}

fn connect(path: &Path) -> Result<(Connection, u32)> {
    let db = Connection::open(path)?;
    let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA {
        bail!(Problem::NewerState { format: version });
    }
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -512;",
    )?;
    Ok((db, version))
}

fn load(db: &mut Connection, path: &Path, version: u32, recent_events: usize) -> Result<Saved> {
    if (1..SCHEMA).contains(&version) {
        copy::keep(db, path, version)?;
    }
    let tx = db.transaction()?;
    let old = (1..3).contains(&version);
    if old {
        migrate::renames(&tx)?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS watched (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS projects (
             id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
             repo TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL,
             defaults TEXT NOT NULL DEFAULT '{}');",
    )?;
    let mut warnings = vec![];
    if (1..10).contains(&version) {
        tx.execute_batch(migrate::tables::OLD)?;
    }
    if old {
        migrate::events(&tx)?;
        migrate::sessions(&tx, path.parent().context("la base de datos no tiene carpeta")?)?;
    }
    if (1..4).contains(&version) {
        migrate::notices(&tx)?;
    }
    if (1..5).contains(&version) {
        migrate::steps(&tx)?;
    }
    if (1..8).contains(&version) {
        migrate::spent(&tx)?;
    }
    if (1..9).contains(&version) {
        migrate::runs::sessions(&tx)?;
        migrate::runs::events(&tx)?;
    }
    if (1..10).contains(&version) {
        warnings = migrate::tables::split(&tx, path, version)?;
    }
    tx.execute_batch(runs::TABLES)?;
    let mut records = vec![];
    for number in runs::numbers(&tx, WORKFLOW)? {
        let job = JobId(number as u32);
        match runs::load_workflow(&tx, number)? {
            Ok(Found { record, lost }) => {
                records.push(record);
                warnings.extend((lost > 0).then(|| runs::lost_entries(&job, lost)));
            }
            Err(e) => {
                runs::set_aside(&tx, (WORKFLOW, number))?;
                let cause = failure(e);
                warnings.push(Problem::UnreadableJob { job, path: path.into(), cause }.into());
            }
        }
    }
    let mut worktrees: Vec<Worktree> = vec![];
    for (id, data) in rows(&tx, "SELECT id, data FROM worktrees ORDER BY id")? {
        match serde_json::from_slice::<Worktree>(&data) {
            Ok(w) if i64::from(w.id.0) == id => {
                let loaded = |job| records.iter().any(|r: &Record| r.job.id == job);
                if w.job.is_none_or(loaded) {
                    worktrees.push(w);
                }
            }
            _ => warnings
                .push(Problem::UnreadableWorktree { worktree: WorktreeId(id as u32) }.into()),
        }
    }
    let mut sessions = vec![];
    for number in runs::numbers(&tx, SESSION)? {
        let session = SessionId(number as u32);
        let unreadable = || Problem::UnreadableSession { session }.into();
        let Some(Found { record, lost }) = runs::load_session(&tx, number)? else {
            runs::set_aside(&tx, (SESSION, number))?;
            warnings.push(unreadable());
            continue;
        };
        warnings.extend((lost > 0).then(|| runs::lost_entries(&session, lost)));
        if worktrees.iter().any(|w| w.id == record.worktree()) {
            sessions.push(record);
        } else {
            warnings.push(unreadable());
        }
    }
    let mut externals = vec![];
    for number in runs::numbers(&tx, EXTERNAL)? {
        match runs::load_external(&tx, number)? {
            Some(mut record) => {
                let _ = record.run.apply(Report::Disconnected);
                externals.push(record);
            }
            None => {
                runs::set_aside(&tx, (EXTERNAL, number))?;
                let run = RunId::External(number as u32);
                warnings.push(Failure::other(t!(daemon.unreadable_external, run = run)));
            }
        }
    }
    let watched = rows(&tx, "SELECT id, data FROM watched ORDER BY id")?;
    let watched = watched.into_iter().filter_map(|(id, data)| {
        serde_json::from_slice(&data).ok().filter(|group: &Group| i64::from(group.id) == id)
    });
    let watched = watched.collect();
    let mut projects = vec![];
    let mut query =
        tx.prepare("SELECT id, name, repo, created_at, defaults FROM projects ORDER BY id")?;
    let found = query.query_map([], |r| {
        Ok(Project {
            id: ProjectId(r.get(0)?),
            name: r.get(1)?,
            repo: r.get::<_, String>(2)?.into(),
            created_at: r.get::<_, i64>(3)? as u64,
            defaults: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
        })
    })?;
    for project in found {
        match project {
            Ok(project) => projects.push(project),
            Err(e) => warnings.push(failure(e.into()).under(Problem::UnreadableProject)),
        }
    }
    drop(query);
    let query = format!("SELECT seq, data FROM events ORDER BY seq DESC LIMIT {recent_events}");
    let mut events: Vec<Event> = rows(&tx, &query)?
        .into_iter()
        .filter_map(|(_, data)| serde_json::from_slice(&data).ok())
        .collect();
    events.reverse();
    let commands = "SELECT 0, value FROM settings WHERE key = 'commands'";
    let commands = rows(&tx, commands)?
        .first()
        .and_then(|(_, data)| serde_json::from_slice(data).ok())
        .unwrap_or_default();
    let security = "SELECT 0, value FROM settings WHERE key = 'security'";
    let security = rows(&tx, security)?
        .first()
        .and_then(|(_, data)| serde_json::from_slice(data).ok())
        .filter(|security: &SecurityDefault| security.valid())
        .unwrap_or_default();
    let permission_mode = "SELECT 0, value FROM settings WHERE key = 'permission_mode'";
    let permission_mode = rows(&tx, permission_mode)?
        .first()
        .and_then(|(_, data)| serde_json::from_slice(data).ok())
        .unwrap_or_default();
    let next = |sql: &str| tx.query_row(sql, [], |r| r.get::<_, i64>(0));
    let next_job = runs::next(&tx, WORKFLOW, "last_discarded")?;
    let next_session = runs::next(&tx, SESSION, "last_session")?;
    let next_external = runs::next(&tx, EXTERNAL, "last_external")?;
    let next_worktree = next(
        "SELECT 1 + coalesce(max(id), 0) FROM
             (SELECT id FROM worktrees
              UNION ALL SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'last_worktree')",
    )?;
    let next_event = next("SELECT 1 + coalesce(max(seq), 0) FROM events")?;
    tx.pragma_update(None, "user_version", SCHEMA)?;
    tx.commit()?;
    Ok(Saved {
        records,
        sessions,
        worktrees,
        projects,
        externals,
        watched,
        events,
        commands,
        security,
        permission_mode,
        next_job,
        next_session,
        next_worktree: next_worktree as u32,
        next_external,
        next_event: next_event as u64,
        warnings,
    })
}

fn rows(db: &Connection, sql: &str) -> Result<Vec<(i64, Vec<u8>)>> {
    let mut query = db.prepare(sql)?;
    let rows = query.query_map([], |r| {
        Ok((r.get(0)?, r.get_ref(1)?.as_bytes().unwrap_or_default().to_vec()))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use stardust_core::{
        Backend, DiffStat, Engine, Notice, Spent, ToolCall, ToolEnd, ToolKind, WorktreeStatus,
        run::{Content, Outcome, Status},
    };

    fn open(dir: &Path) -> (Store, Saved) {
        Store::open(dir, usize::MAX >> 1).unwrap()
    }

    fn said(failure: &Failure) -> String {
        stardust_texts::set_lang(stardust_texts::Lang::Es);
        stardust_texts::failure(failure)
    }

    fn contents(talk: &Transcript) -> Vec<Content> {
        talk.entries.iter().map(|entry| entry.content.clone()).collect()
    }

    fn spent(record: &SessionRecord) -> Spent {
        Spent { tokens: record.now().tokens, cost_usd: record.now().cost_usd }
    }

    #[test]
    fn events_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let event = |seq| Event {
            seq,
            at: 0,
            about: stardust_core::Subject::System,
            kind: stardust_core::EventKind::System,
            notice: stardust_core::Notice::Finished,
        };
        let events: Vec<_> = (1..=MAX_EVENTS + 10).map(event).collect();
        open(dir.path()).0.save(std::iter::empty(), &[], &events).unwrap();
        let saved = open(dir.path()).1;
        assert_eq!((saved.events.len() as u64, saved.events[0].seq), (MAX_EVENTS, 11));
        assert_eq!(saved.next_event, MAX_EVENTS + 11);
    }

    const V1: &str = r#"{"workflow":{"id":4,"spec":{"name":"Demo","repo":"/r","base_branch":"main","edges":[{"from":"plan","to":"gate","label":""}]},"nodes":[{"id":"plan","name":"Planner","role":"planner","kind":{"type":"agent","prompt":"x","model":"sonnet"},"status":"verified","attempt":1,"started_at":1,"ended_at":2,"steps":[],"tokens":0,"cost_usd":0.0,"diff":{"files":0,"added":0,"removed":0},"commit":"c1","summary":"","error":"detenido por ti","log_lines":3,"directives":[]},{"id":"gate","name":"Gate","role":"gate","kind":{"type":"gate"},"status":"checkpoint","attempt":1,"started_at":1,"ended_at":null,"steps":[],"tokens":0,"cost_usd":0.0,"diff":{"files":0,"added":0,"removed":0},"commit":"c1","summary":"","error":null,"log_lines":0,"directives":[]}],"created_at":0},"base":"b","node_bases":{"plan":"b"}}"#;

    fn write_v1(dir: &Path) {
        let db = Connection::open(dir.join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE workflows (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        db.execute("INSERT INTO workflows VALUES (4, ?), (6, x'ff00'), (7, '{\"raro\":1}')", [V1])
            .unwrap();
    }

    #[test]
    fn version_1_is_migrated_and_unreadable_rows_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        write_v1(dir.path());
        for warnings in [2, 0] {
            let (store, saved) = open(dir.path());
            assert_eq!(saved.records.len(), 1);
            let kind = serde_json::to_value(&saved.records[0].job.nodes[0].spec.kind).unwrap();
            assert_eq!(kind["engine"], json!({ "backend": "claude", "model": "sonnet" }));
            assert_eq!(saved.records[0].job.nodes[0].error, Some(Problem::Stopped.into()));
            assert_eq!(saved.next_job, 8, "no reutiliza el número del que no se pudo leer");
            assert_eq!(saved.warnings.len(), warnings, "se avisa una vez");
            let kept = rows(&store.db, "SELECT number, data FROM unreadable").unwrap();
            assert_eq!(kept, [(6, vec![0xff, 0]), (7, b"{\"raro\":1}".to_vec())]);
        }
        assert!(dir.path().join("stardust.db.formato-1").exists());
    }

    #[test]
    fn version_2_sessions_get_their_worktree_and_a_copy_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let old = |id: u32, status: &str, files: u32, extra: Value| {
            let mut session = json!({
                "id": id, "title": "Hola", "project": 3, "repo": "/r", "base_branch": "main",
                "engine": { "backend": "claude", "model": null }, "status": status, "model": null,
                "cost_usd": 0.5, "diff": { "files": files, "added": 1, "removed": 0 },
                "commit": if files > 0 { json!("t") } else { Value::Null },
                "delivered": null, "created_at": 9,
            });
            session.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({
                "session": session, "conversation": { "entries": [{ "type": "problem", "text": "sin red" }], "forgotten": 0 },
                "base": "b", "tip": "t", "prepared": true, "resume": "abc",
            })
            .to_string()
        };
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE projects (
                 id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
                 repo TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL);
             INSERT INTO projects VALUES (3, 'Pagos', '/r', 5);
             INSERT INTO settings VALUES ('last_session', '7');
             PRAGMA user_version = 2;",
        )
        .unwrap();
        let pull = json!({ "delivered": "https://github.com/a/b/pull/7" });
        let merged = json!({ "delivered": "abc123" });
        for (id, data) in [
            (1, old(1, "waiting", 2, pull)),
            (2, old(2, "working", 0, json!({}))),
            (4, old(4, "waiting", 0, merged)),
        ] {
            db.execute("INSERT INTO sessions VALUES (?, ?)", params![id, data]).unwrap();
        }
        for (seq, job, node) in [(1, Some(4), Some("plan")), (2, None, None)] {
            let event = json!({
                "seq": seq, "at": 1, "workflow": job, "node": node, "kind": "system",
                "message": "sesión archivada",
            });
            db.execute("INSERT INTO events VALUES (?, ?)", params![seq, event.to_string()])
                .unwrap();
        }
        drop(db);
        for _ in 0..2 {
            let (_, saved) = open(dir.path());
            assert_eq!((saved.sessions.len(), saved.warnings.len()), (3, 0));
            assert_eq!((saved.next_session, saved.next_worktree), (8, 8));
            assert_eq!(saved.projects[0].defaults, ProjectDefaults::default());
            let plan = "plan".try_into().unwrap();
            assert_eq!(saved.events[0].about, (JobId(4), &plan).into());
            assert_eq!(saved.events[1].about, stardust_core::Subject::System);
            assert_eq!(saved.events[1].notice, Notice::SessionArchived);
            let w = &saved.worktrees;
            assert_eq!(w[0].path, dir.path().join("worktrees/sesion-1"));
            assert_eq!((w[0].branch.as_str(), w[0].commit()), ("stardust/sesion-1", Some("t")));
            assert_eq!(w[0].delivery().unwrap().state, stardust_core::DeliveryState::Open);
            assert!(w[1].unsaved && saved.sessions[1].idle().is_err());
            assert_eq!(w[2].deliveries[0].state, stardust_core::DeliveryState::Merged);
            assert_eq!(saved.sessions[2].worktree(), WorktreeId(4));
            assert_eq!(saved.sessions[0].resume.as_deref(), Some("abc"));
            assert_eq!(saved.sessions[0].now().status(), Status::Ended(Outcome::Done));
            let entry = Content::Problem { failure: Failure::other("sin red") };
            assert_eq!(contents(saved.sessions[0].transcript()), [entry]);
        }
        let copy = Connection::open(dir.path().join("stardust.db.formato-2")).unwrap();
        let version: u32 = copy.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!((version, rows(&copy, "SELECT id, data FROM sessions").unwrap().len()), (2, 3));
    }

    #[test]
    fn version_3_texts_become_notices_and_a_copy_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let session = json!({
            "id": 2, "title": "Hola", "worktree": 1, "engine": Engine::default(),
            "status": "done", "model": null, "cost_usd": null, "created_at": 1,
        });
        let mut record: Value = serde_json::from_str(V1).unwrap();
        let mut job = record["workflow"].take();
        job["nodes"][0]["kind"] = json!({ "type": "agent", "prompt": "x", "engine": {} });
        job["nodes"][0]["error"] = json!("tiempo máximo agotado");
        job["nodes"][1]["status"] = json!("failed");
        job["nodes"][1]["error"] = json!("falta un test");
        let done = json!({ "status": "ok", "started_at": 1, "ended_at": 2 });
        job["nodes"][0]["steps"] = json!([{ "id": "a", "tool": "Read", "detail": "a.rs" }]);
        job["nodes"][0]["steps"][0]
            .as_object_mut()
            .unwrap()
            .extend(done.as_object().unwrap().clone());
        let record = json!({ "job": job, "base": "b", "node_bases": {} });
        let record = record.to_string();
        let worktree = json!({
            "id": 1, "repo": "/r", "path": "/w", "branch": "b", "base_branch": "main",
            "base": "b", "tip": "t", "diff": { "files": 0, "added": 0, "removed": 0 },
            "status": "free", "ready": true, "unsaved": false, "deliveries": [], "created_at": 1,
        });
        let entries = [
            ("person", "aprobado"),
            ("note", "Has parado aquí."),
            ("note", "Cambios fusionados en main."),
            ("note", "Pull request abierto: https://x/pull/1"),
            ("note", "otra nota"),
            ("problem", "El agente se ha cerrado a mitad."),
            ("problem", "sin red"),
        ]
        .map(|(kind, text)| json!({ "type": kind, "text": text }));
        let said = json!({ "type": "step", "id": "a", "tool": "run_command", "detail": "ls", "failed": false });
        let entries: Vec<_> = entries.into_iter().chain([said]).collect();
        let chat = json!({
            "session": session, "conversation": { "entries": entries, "forgotten": 0 },
        });
        let texts = [
            ("gate", "aprobado", Notice::Approved),
            ("gate", "rechazado: a: b", Notice::Rejected { reason: "a: b".into() }),
            ("tool", "Bash: ls: x", Notice::Tool { tool: "Bash".into(), detail: "ls: x".into() }),
            ("spawn", "job creado: Uno", Notice::JobCreated { name: "Uno".into() }),
            (
                "started",
                "iniciado con Claude Code opus (2)",
                Notice::Started {
                    engine: Some(Engine::new(Backend::Claude, Some("opus"))),
                    attempt: 2,
                },
            ),
            (
                "started",
                "iniciado con Codex (modelo predeterminado) (1)",
                Notice::Started { engine: Some(Engine::new(Backend::Codex, None)), attempt: 1 },
            ),
            ("started", "iniciado (3)", Notice::Started { engine: None, attempt: 3 }),
            ("started", "preparando la revisión (1)", Notice::PreparingReview { attempt: 1 }),
            (
                "merged",
                "fusionado en main: abc",
                Notice::Merged { base: "main".into(), commit: "abc".into() },
            ),
            ("cancelled", "detenido por ti", Notice::Stopped),
            ("fault", "interrumpido por el daemon", Notice::Failed(Problem::Interrupted.into())),
            ("fault", "algo: raro", Notice::Failed(Failure::other("algo: raro"))),
            ("system", "algo: raro", Notice::Text { text: "algo: raro".into() }),
        ];
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE jobs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             PRAGMA user_version = 3;",
        )
        .unwrap();
        db.execute("INSERT INTO jobs VALUES (4, ?)", [&record]).unwrap();
        db.execute("INSERT INTO worktrees VALUES (1, ?)", [worktree.to_string()]).unwrap();
        db.execute("INSERT INTO sessions VALUES (2, ?)", [chat.to_string()]).unwrap();
        for (seq, (kind, text, _)) in texts.iter().enumerate() {
            let event = json!({
                "seq": seq + 1, "at": 1, "about": { "type": "system" }, "kind": kind,
                "message": text,
            });
            db.execute("INSERT INTO events VALUES (?, ?)", params![seq + 1, event.to_string()])
                .unwrap();
        }
        drop(db);
        for _ in 0..2 {
            let (_, saved) = open(dir.path());
            assert_eq!(saved.warnings, []);
            let nodes = &saved.records[0].job.nodes;
            assert_eq!(nodes[0].error, Some(Failure::other("tiempo máximo agotado")));
            let rejected = Problem::Rejected { reason: "falta un test".into() };
            assert_eq!(nodes[1].error, Some(rejected.into()));
            let expected = [
                Content::Person { text: "aprobado".into(), files: vec![] },
                Content::Note { notice: Notice::TurnStopped },
                Content::Note {
                    notice: Notice::Merged { base: "main".into(), commit: String::new() },
                },
                Content::Note { notice: Notice::PullRequest { url: "https://x/pull/1".into() } },
                Content::Note { notice: Notice::Text { text: "otra nota".into() } },
                Content::Problem { failure: Problem::AgentClosed.into() },
                Content::Problem { failure: Failure::other("sin red") },
                Content::Tool(ToolCall {
                    kind: ToolKind::Run,
                    tool: "run_command".into(),
                    detail: "ls".into(),
                    started_at: None,
                    ended: Some(ToolEnd::new(None, false)),
                    ..ToolCall::default()
                }),
            ];
            let read = ToolCall {
                kind: ToolKind::Read,
                tool: "Read".into(),
                detail: "a.rs".into(),
                started_at: Some(1),
                ended: Some(ToolEnd::new(Some(2), false)),
                ..ToolCall::default()
            };
            assert_eq!(saved.records[0].job.nodes[0].steps[0].call, read);
            assert_eq!(saved.records[0].job.nodes[0].spent, Spent::default());
            assert_eq!(contents(saved.sessions[0].transcript()), expected);
            let notices: Vec<_> = saved.events.into_iter().map(|e| e.notice).collect();
            assert_eq!(notices, texts.clone().map(|(_, _, notice)| notice));
        }
        let copy = Connection::open(dir.path().join("stardust.db.formato-3")).unwrap();
        assert_eq!(rows(&copy, "SELECT id, data FROM jobs").unwrap()[0].1, record.as_bytes());
    }

    #[test]
    fn what_was_delivered_is_kept_until_it_reaches_its_worktree() {
        let dir = tempfile::tempdir().unwrap();
        let mut record: Value = serde_json::from_str(V1).unwrap();
        let mut job = record["workflow"].take();
        job["nodes"][0]["kind"] = json!({ "type": "agent", "prompt": "x", "engine": {} });
        job["nodes"][0]["error"] = Value::Null;
        job["delivered"] = json!("https://x/pull/1");
        job["spec"]["workflow"] = json!("Estándar");
        let record = json!({ "job": job, "base": "b", "node_bases": {} });
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE jobs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             PRAGMA user_version = 5;",
        )
        .unwrap();
        db.execute("INSERT INTO jobs VALUES (4, ?)", [record.to_string()]).unwrap();
        drop(db);
        for _ in 0..2 {
            let saved = open(dir.path()).1;
            assert_eq!(saved.warnings, []);
            assert_eq!(saved.records[0].delivered.as_deref(), Some("https://x/pull/1"));
        }
    }

    #[test]
    fn version_7_tools_take_their_new_shape_and_a_zero_is_not_a_known_amount() {
        let dir = tempfile::tempdir().unwrap();
        let step = |id: &str, failed: Value| {
            json!({ "type": "step", "id": id, "kind": "run", "tool": "Bash", "detail": "ls",
                    "failed": failed })
        };
        let turn = |first: u32, cost: f64| {
            json!({ "first": first, "started_at": 1,
                    "ended": { "at": 2, "status": "done", "cost_usd": cost } })
        };
        let talk = json!({
            "turns": [turn(0, 0.), turn(1, 0.5), { "first": 2, "started_at": 3, "ended": null }],
            "entries": [step("a", json!(false)), step("b", json!(true)), step("c", Value::Null)],
            "forgotten": 0,
        });
        let session = |cost: f64| {
            json!({ "id": 3, "title": "Hola", "worktree": 1, "engine": Engine::default(),
                    "status": "done", "model": null, "cost_usd": cost, "created_at": 1 })
        };
        let node = |id: &str, tokens: u32, cost: f64| {
            let step = |status: &str, ended_at: Value| {
                json!({ "id": "a", "kind": "run", "tool": "Bash", "detail": "ls",
                        "status": status, "started_at": 5, "ended_at": ended_at })
            };
            json!({ "id": id, "name": id, "role": "gate", "kind": { "type": "gate" },
                    "status": "verified", "attempt": 1, "started_at": 1, "ended_at": 9,
                    "steps": [step("ok", json!(6)), step("failed", json!(7)),
                              step("running", Value::Null)],
                    "tokens": tokens, "cost_usd": cost, "past_cost_usd": 0.0,
                    "diff": DiffStat::default(), "commit": null, "summary": "", "error": null,
                    "log_lines": 0, "directives": [] })
        };
        let job = json!({
            "id": 4, "spec": { "name": "x", "repo": "/r", "base_branch": "main", "edges": [] },
            "nodes": [node("a", 0, 0.), node("b", 12, 0.25)], "created_at": 0,
        });
        let job = json!({ "job": job, "base": null, "node_bases": {} }).to_string();
        let worktree = json!({
            "id": 1, "path": "/w", "branch": "b", "repo": "/r", "base_branch": "main",
            "base": "b", "tip": "t", "created_at": 1, "diff": DiffStat::default(),
            "status": WorktreeStatus::Free, "ready": true,
        });
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE jobs (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE subagents (session INTEGER NOT NULL, id TEXT NOT NULL,
                 data TEXT NOT NULL, PRIMARY KEY (session, id));
             PRAGMA user_version = 7;",
        )
        .unwrap();
        db.execute("INSERT INTO jobs VALUES (4, ?)", [job]).unwrap();
        db.execute("INSERT INTO worktrees VALUES (1, ?)", [worktree.to_string()]).unwrap();
        for (id, cost) in [(3, 0.), (5, 1.5)] {
            let mut session = session(cost);
            session["id"] = json!(id);
            let record = json!({ "session": session, "conversation": talk }).to_string();
            db.execute("INSERT INTO sessions VALUES (?, ?)", params![id, record]).unwrap();
        }
        db.execute("INSERT INTO subagents VALUES (3, 'sub', ?)", [talk.to_string()]).unwrap();
        drop(db);

        for _ in 0..2 {
            let (store, saved) = open(dir.path());
            assert_eq!(saved.warnings, []);
            let costs: Vec<_> = saved.sessions.iter().map(spent).collect();
            let cost = |cost_usd| Spent { tokens: None, cost_usd };
            assert_eq!(costs, [cost(None), cost(Some(1.5))]);
            let inside = store.subagent(SessionId(3), "sub").unwrap().unwrap();
            for talk in [saved.sessions[0].transcript(), &inside] {
                let costs: Vec<_> =
                    talk.turns.iter().map(|t| t.ended.map(|end| end.cost_usd)).collect();
                assert_eq!(costs, [Some(None), Some(Some(0.5)), None]);
                let ends = talk.entries.iter().map(|entry| match &entry.content {
                    Content::Tool(call) => call.ended,
                    other => panic!("{other:?}"),
                });
                let end = |failed| Some(ToolEnd::new(None, failed));
                assert_eq!(ends.collect::<Vec<_>>(), [end(false), end(true), None]);
            }
            let nodes = &saved.records[0].job.nodes;
            let spent = Spent { tokens: Some(12), cost_usd: Some(0.25) };
            assert_eq!((nodes[0].spent, nodes[1].spent), (Spent::default(), spent));
            assert_eq!((nodes[1].past_cost_usd, &nodes[1].model), (None, &None));
            let ends: Vec<_> = nodes[0].steps.iter().map(|step| step.call.ended).collect();
            let end = |at, failed| Some(ToolEnd::new(Some(at), failed));
            assert_eq!(ends, [end(6, false), end(7, true), None]);
            assert_eq!(nodes[0].steps[0].call.started_at, Some(5));
        }
        assert!(dir.path().join("stardust.db.formato-7").exists());
    }

    #[test]
    fn version_6_keeps_its_sessions_and_gains_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = json!({
            "id": 1, "path": "/w", "branch": "b", "repo": "/r", "base_branch": "main",
            "base": "b", "tip": "t", "created_at": 1, "diff": DiffStat::default(),
            "status": WorktreeStatus::Free, "ready": true,
        });
        let entries = json!([{
            "type": "step", "id": "sub", "kind": "subagent", "tool": "Agent",
            "detail": "revisa", "failed": false,
        }]);
        let session = json!({
            "session": {
                "id": 3, "title": "Sesión", "worktree": 1, "engine": Engine::default(),
                "status": "done", "model": null, "cost_usd": 0.5, "created_at": 1,
            },
            "conversation": { "turns": [], "entries": entries, "forgotten": 0 },
        });
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             PRAGMA user_version = 6;",
        )
        .unwrap();
        db.execute("INSERT INTO worktrees VALUES (1, ?)", [worktree.to_string()]).unwrap();
        db.execute("INSERT INTO sessions VALUES (3, ?)", [session.to_string()]).unwrap();
        drop(db);

        let none = || std::iter::empty::<&SessionRecord>();
        let places = || std::iter::empty::<&Worktree>();
        let id = SessionId(3);
        let mut talk = Transcript::default();
        talk.write(talk.adding(Content::Agent { text: "hola".into() })).unwrap();
        {
            let (mut store, saved) = open(dir.path());
            assert_eq!(saved.warnings, []);
            assert_eq!(saved.sessions[0].transcript().entries.len(), 1);
            assert_eq!(store.subagent(id, "sub").unwrap(), None);
            for n in 0..=runs::MAX_SUBAGENTS {
                let name = format!("a{n}");
                let subagents = [(id, &name[..], &talk), (id, "sub", &talk)].into_iter();
                store.save_sessions((none(), subagents, places()), (&[], &[])).unwrap();
            }
        }
        assert!(dir.path().join("stardust.db.formato-6").exists());
        let (mut store, _) = open(dir.path());
        assert_eq!(store.subagent(id, "sub").unwrap(), Some(talk.clone()));
        assert_eq!(store.subagent(id, "a1").unwrap(), None, "solo quedan las últimas");
        assert_eq!(store.subagent(id, "a50").unwrap(), Some(talk));
        let nobody = std::iter::empty::<(SessionId, &str, &Transcript)>();
        store.save_sessions((none(), nobody, places()), (&[id], &[])).unwrap();
        assert_eq!(store.subagent(id, "sub").unwrap(), None);
    }

    #[test]
    fn commands_saved_without_their_repository_are_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _) = open(dir.path());
        let old = r#"{"claude":[{"name":"/mio","description":null}]}"#;
        store.db.execute("INSERT INTO settings VALUES ('commands', ?)", [old]).unwrap();
        drop(store);
        let (reopened, saved) = open(dir.path());
        assert_eq!((saved.commands, saved.warnings), (vec![], vec![]));

        store = reopened;
        let (backend, repo) = (Backend::Claude, "/r".into());
        let known = [AgentCommands { backend, repo, commands: vec![] }];
        store.save_commands(&known).unwrap();
        drop(store);
        assert_eq!(open(dir.path()).1.commands, known);
    }

    #[test]
    fn unusable_database_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let garbage = "esto no es SQLite ".repeat(100);
        std::fs::write(dir.path().join("stardust.db"), &garbage).unwrap();
        let (store, saved) = open(dir.path());
        assert!(saved.records.is_empty() && said(&saved.warnings[0]).contains("apartado-1"));
        let aside = std::fs::read_to_string(dir.path().join("stardust.db.apartado-1")).unwrap();
        assert_eq!(aside, garbage);

        store.db.pragma_update(None, "user_version", 99).unwrap();
        drop(store);
        let (_, saved) = open(dir.path());
        assert!(said(&saved.warnings[0]).contains("más nueva"));
        assert!(dir.path().join("stardust.db.apartado-2").exists());
    }

    #[test]
    fn version_8_sessions_become_runs() {
        let dir = tempfile::tempdir().unwrap();
        let worktree = json!({
            "id": 1, "path": "/w", "branch": "b", "repo": "/r", "base_branch": "main",
            "base": "b", "tip": "t", "created_at": 1, "diff": DiffStat::default(),
            "status": WorktreeStatus::Free, "ready": true,
        });
        let engine = Engine::new(Backend::Claude, Some("opus"));
        let session = |id: u32, status: &str, model: &str| {
            json!({ "id": id, "title": "Hola", "worktree": 1, "engine": engine, "status": status,
                    "archived": id == 1, "model": model, "tokens": 12, "cost_usd": 0.5,
                    "created_at": 1, "subagents": [{ "id": "a", "detail": "x" }] })
        };
        let person = |text: &str| json!({ "type": "person", "text": text });
        let tool = |id: &str| {
            json!({ "type": "step", "id": id, "kind": "run", "tool": "Bash", "detail": "ls",
                    "ended": null })
        };
        let long = "x".repeat(150_000);
        let talk = json!({
            "forgotten": 5,
            "turns": [
                { "first": 3, "started_at": 2, "ended": { "at": 3, "status": "limit", "cost_usd": 0.5 } },
                { "first": 8, "started_at": 4, "ended": null },
            ],
            "entries": [tool("a"), { "type": "agent", "text": long }, tool("a"), person("dos"),
                        tool("4")],
        });
        let empty = json!({ "entries": [], "forgotten": 0 });
        let db = Connection::open(dir.path().join("stardust.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE worktrees (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             PRAGMA user_version = 8;",
        )
        .unwrap();
        db.execute("INSERT INTO worktrees VALUES (1, ?)", [worktree.to_string()]).unwrap();
        for (id, session, talk) in [
            (1, session(1, "stopped", "opus-5"), &empty),
            (2, session(2, "working", "opus-5"), &talk),
        ] {
            let record = json!({ "session": session, "conversation": talk, "resume": "abc",
                                 "accepted": Engine::default() });
            db.execute("INSERT INTO sessions VALUES (?, ?)", params![id, record.to_string()])
                .unwrap();
        }
        for (seq, about) in [
            json!({ "type": "session", "session": 2 }),
            json!({ "type": "job", "job": 4, "node": "plan" }),
            json!({ "type": "worktree", "worktree": 1 }),
        ]
        .into_iter()
        .enumerate()
        {
            let event = json!({ "seq": seq, "at": 1, "about": about, "kind": "system",
                                "notice": Notice::Finished });
            db.execute("INSERT INTO events VALUES (?, ?)", params![seq, event.to_string()])
                .unwrap();
        }
        drop(db);
        for _ in 0..2 {
            let (_, mut saved) = open(dir.path());
            assert_eq!(saved.warnings, []);
            let plan = "plan".try_into().unwrap();
            let abouts: Vec<_> = saved.events.iter().map(|event| event.about.clone()).collect();
            assert_eq!(
                abouts,
                [SessionId(2).into(), (JobId(4), &plan).into(), WorktreeId(1).into()]
            );
            let first = &saved.sessions[0];
            assert_eq!(first.now().status(), Status::Ended(Outcome::Stopped));
            assert!(first.run.archived() && first.transcript().turns.is_empty());
            assert_eq!(first.now().model.as_deref(), Some("opus-5"));
            assert_eq!(spent(first), Spent { tokens: Some(12), cost_usd: Some(0.5) });
            assert_eq!((first.engine(), &first.accepted), (&engine, &Some(Engine::default())));
            assert_eq!((first.resume.as_deref(), first.run.steps().len()), (Some("abc"), 1));

            let second = &mut saved.sessions[1];
            let talk = second.transcript();
            let ids: Vec<_> = talk.entries.iter().map(|entry| entry.id.as_str()).collect();
            assert_eq!(ids, ["a", "6", "7", "8", "9", "10", "11"]);
            let turns: Vec<_> = talk.turns.iter().map(|t| (t.number, t.first)).collect();
            assert_eq!(turns, [(1, 3), (2, 10)]);
            assert_eq!(talk.turns[0].ended.unwrap().outcome, Outcome::Limit);
            assert!(second.recover(9) && second.idle().is_ok());
            assert_eq!(second.now().status(), Status::Ended(Outcome::Failed));
            assert_eq!(second.transcript().next(), 13);
        }
        assert!(dir.path().join("stardust.db.formato-8").exists());
    }
}
