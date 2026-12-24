use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, ErrorCode, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use stardust_core::{
    Conversation, Event, NodeId, Project, ProjectId, Session, SessionId, Workflow, WorkflowId,
};

use crate::config;

const MAX_EVENTS: u64 = 5000;
/// 1: agentes con `model`, solo de Claude. 2: agentes con `engine`.
const SCHEMA: u32 = 2;

/// Un workflow y lo que el daemon necesita saber de él y no interesa a los clientes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub workflow: Workflow,
    /// Commit de la rama base del que parten todas las raíces: `base..gate` es lo que se entrega.
    pub base: Option<String>,
    /// Commit de partida del último intento terminado de cada nodo.
    pub node_bases: BTreeMap<NodeId, String>,
    /// Ficheros que forman el log del intento actual de cada nodo.
    #[serde(default)]
    pub logs: BTreeMap<NodeId, Vec<Segment>>,
    /// Preguntas ya respondidas de cada nodo, por rondas.
    #[serde(default)]
    pub asked: BTreeMap<NodeId, Vec<Vec<String>>>,
    /// Se pidió descartarlo: si el daemon muere a medias, se termina al arrancar.
    #[serde(default)]
    pub discarding: bool,
}

/// Una sesión y lo que hace falta para seguirla.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session: Session,
    pub conversation: Conversation,
    /// Commit de la rama base del que parte: `base..tip` es lo que se entrega.
    pub base: String,
    /// Punta de la rama de la sesión.
    pub tip: String,
    /// Ya tiene worktree.
    pub prepared: bool,
    /// Con qué identificador la reanuda la herramienta.
    #[serde(default)]
    pub resume: Option<String>,
}

/// Trozo de log. Un nodo que corrige y repite escribe un fichero por ejecución.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    /// Ocupa una línea antes del contenido.
    pub title: Option<String>,
    pub path: PathBuf,
    pub lines: u64,
}

pub struct Store {
    db: Connection,
    _lock: std::fs::File,
}

/// Lo que había guardado.
pub struct Saved {
    pub records: Vec<Record>,
    pub sessions: Vec<SessionRecord>,
    pub projects: Vec<Project>,
    /// Los eventos más recientes, del más antiguo al más nuevo.
    pub events: Vec<Event>,
    pub running: bool,
    pub next_workflow: u32,
    pub next_session: u32,
    pub next_event: u64,
    /// Avisos para la persona, si algo no se pudo leer.
    pub warnings: Vec<String>,
}

impl Store {
    /// Abre el estado guardado. Lo que no se entiende se aparta, nunca se borra ni impide arrancar.
    pub fn open(dir: &Path, recent_events: usize) -> Result<(Self, Saved)> {
        config::private_dir(dir)?;
        let lock = config::lock(&dir.join("lock"))?;
        let path = dir.join("stardust.db");
        let (db, saved) = match open_db(&path, recent_events) {
            Ok(found) => found,
            Err(e) if is_unusable(&e) => {
                let aside = set_aside(&path)?;
                let (db, mut saved) = open_db(&path, recent_events)?;
                saved.warnings.push(format!(
                    "no se pudo abrir el estado guardado ({e:#}); se empieza de cero y el anterior \
                     queda en {}",
                    aside.display()
                ));
                (db, saved)
            }
            Err(e) => return Err(e),
        };
        Ok((Self { db, _lock: lock }, saved))
    }

    /// Guarda todo o nada.
    pub fn save<'a>(
        &mut self,
        records: impl Iterator<Item = &'a Record>,
        discarded: &[WorkflowId],
        events: &[Event],
        running: bool,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for r in records {
            tx.prepare_cached("INSERT OR REPLACE INTO workflows VALUES (?, ?)")?
                .execute(params![r.workflow.id.0, serde_json::to_string(r)?])?;
        }
        for id in discarded {
            tx.execute("DELETE FROM workflows WHERE id = ?", [id.0])?;
            // Su número no se reutiliza: sigue en el historial y quizá en alguna rama.
            tx.execute(
                "INSERT INTO settings VALUES ('last_discarded', ?1) ON CONFLICT (key)
                 DO UPDATE SET value = max(CAST(value AS INTEGER), ?1)",
                [id.0],
            )?;
        }
        for e in events {
            tx.prepare_cached("INSERT INTO events VALUES (?, ?)")?
                .execute(params![e.seq as i64, serde_json::to_string(e)?])?;
        }
        if let Some(last) = events.last() {
            let oldest = last.seq.saturating_sub(MAX_EVENTS) as i64;
            tx.prepare_cached("DELETE FROM events WHERE seq <= ?")?.execute([oldest])?;
        }
        if running {
            tx.execute("DELETE FROM settings WHERE key = 'paused'", [])?;
        } else {
            tx.execute("INSERT OR REPLACE INTO settings VALUES ('paused', '1')", [])?;
        }
        Ok(tx.commit()?)
    }

    pub fn add_project(&mut self, name: String, repo: PathBuf, at: u64) -> Result<Project> {
        let path = repo.to_str().context("la ruta de la carpeta no es texto válido")?;
        self.db.execute(
            "INSERT INTO projects (name, repo, created_at) VALUES (?, ?, ?)",
            params![name, path, at as i64],
        )?;
        let id = ProjectId(u32::try_from(self.db.last_insert_rowid())?);
        Ok(Project { id, name, repo, created_at: at })
    }

    pub fn rename_project(&mut self, id: ProjectId, name: &str) -> Result<()> {
        self.db.execute("UPDATE projects SET name = ? WHERE id = ?", params![name, id.0])?;
        Ok(())
    }

    pub fn remove_project(&mut self, id: ProjectId) -> Result<()> {
        self.db.execute("DELETE FROM projects WHERE id = ?", [id.0])?;
        Ok(())
    }

    pub fn save_sessions<'a>(
        &mut self,
        records: impl Iterator<Item = &'a SessionRecord>,
        removed: &[SessionId],
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for r in records {
            tx.prepare_cached("INSERT OR REPLACE INTO sessions VALUES (?, ?)")?
                .execute(params![r.session.id.0, serde_json::to_string(r)?])?;
        }
        for id in removed {
            tx.execute("DELETE FROM sessions WHERE id = ?", [id.0])?;
        }
        // Un número usado no se reutiliza: puede quedar en alguna rama.
        tx.execute(
            "INSERT OR REPLACE INTO settings
             SELECT 'last_session', max(coalesce((SELECT max(id) FROM sessions), 0),
                 coalesce((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'last_session'), 0),
                 ?)",
            [removed.iter().map(|id| id.0).max().unwrap_or(0)],
        )?;
        Ok(tx.commit()?)
    }
}

#[derive(Debug)]
struct NewerSchema(u32);

impl std::fmt::Display for NewerSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "es de una versión más nueva de Stardust, formato {}", self.0)
    }
}

impl std::error::Error for NewerSchema {}

/// El contenido no sirve, a diferencia de un fallo pasajero (permisos, disco lleno).
fn is_unusable(e: &anyhow::Error) -> bool {
    let code = e.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code);
    e.is::<NewerSchema>()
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
    // Con sus ficheros auxiliares, o se perderían los últimos cambios.
    for extra in ["-wal", "-shm"] {
        if suffixed(extra).exists() {
            std::fs::rename(suffixed(extra), suffixed(&format!("{aside}{extra}")))?;
        }
    }
    std::fs::rename(path, suffixed(&aside))?;
    Ok(suffixed(&aside))
}

fn open_db(path: &Path, recent_events: usize) -> Result<(Connection, Saved)> {
    let mut db = Connection::open(path)?;
    let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA {
        return Err(NewerSchema(version).into());
    }
    db.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA cache_size = -512;",
    )?;
    let tx = db.transaction()?;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS workflows (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS unreadable (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS sessions (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS projects (
             id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL,
             repo TEXT NOT NULL UNIQUE, created_at INTEGER NOT NULL);",
    )?;

    let (mut records, mut warnings) = (vec![], vec![]);
    for (id, data) in rows(&tx, "SELECT id, data FROM workflows ORDER BY id")? {
        match parse_record(id, &data, version) {
            Ok(record) => {
                if version < 2 {
                    let data = serde_json::to_string(&record)?;
                    tx.execute("UPDATE workflows SET data = ? WHERE id = ?", params![data, id])?;
                }
                records.push(record);
            }
            Err(e) => {
                tx.execute(
                    "INSERT OR REPLACE INTO unreadable SELECT id, data FROM workflows WHERE id = ?",
                    [id],
                )?;
                tx.execute("DELETE FROM workflows WHERE id = ?", [id])?;
                warnings.push(format!(
                    "WF-{id:02} no se pudo leer ({e:#}); sus datos quedan en la tabla «unreadable» \
                     de {} y su trabajo, en los worktrees",
                    path.display()
                ));
            }
        }
    }
    let mut sessions = vec![];
    for (id, data) in rows(&tx, "SELECT id, data FROM sessions ORDER BY id")? {
        // Se queda en la base de datos: no se borra lo que no se entiende.
        match serde_json::from_slice::<SessionRecord>(&data) {
            Ok(record) if i64::from(record.session.id.0) == id => sessions.push(record),
            _ => warnings.push(format!("la sesión S-{id:02} no se pudo leer y no se muestra")),
        }
    }
    let mut projects = vec![];
    let mut query = tx.prepare("SELECT id, name, repo, created_at FROM projects ORDER BY id")?;
    let found = query.query_map([], |r| {
        Ok(Project {
            id: ProjectId(r.get(0)?),
            name: r.get(1)?,
            repo: r.get::<_, String>(2)?.into(),
            created_at: r.get::<_, i64>(3)? as u64,
        })
    })?;
    for project in found {
        match project {
            Ok(project) => projects.push(project),
            Err(e) => warnings.push(format!("un proyecto no se pudo leer y no se muestra: {e}")),
        }
    }
    drop(query);
    let query = format!("SELECT seq, data FROM events ORDER BY seq DESC LIMIT {recent_events}");
    let mut events: Vec<Event> = rows(&tx, &query)?
        .into_iter()
        .filter_map(|(_, data)| serde_json::from_slice(&data).ok())
        .collect();
    events.reverse();
    let next = |sql: &str| tx.query_row(sql, [], |r| r.get::<_, i64>(0));
    let next_workflow = next(
        "SELECT 1 + coalesce(max(id), 0) FROM
             (SELECT id FROM workflows UNION ALL SELECT id FROM unreadable
              UNION ALL SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'last_discarded')",
    )?;
    let next_session = next(
        "SELECT 1 + coalesce(max(id), 0) FROM
             (SELECT id FROM sessions
              UNION ALL SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'last_session')",
    )?;
    let next_event = next("SELECT 1 + coalesce(max(seq), 0) FROM events")?;
    let paused = next("SELECT count(*) FROM settings WHERE key = 'paused'")? > 0;
    tx.pragma_update(None, "user_version", SCHEMA)?;
    tx.commit()?;
    let saved = Saved {
        records,
        sessions,
        projects,
        events,
        running: !paused,
        next_workflow: next_workflow as u32,
        next_session: next_session as u32,
        next_event: next_event as u64,
        warnings,
    };
    Ok((db, saved))
}

/// Como bytes: una celda dañada puede no ser texto válido.
fn rows(db: &Connection, sql: &str) -> Result<Vec<(i64, Vec<u8>)>> {
    let mut query = db.prepare(sql)?;
    let rows = query.query_map([], |r| {
        Ok((r.get(0)?, r.get_ref(1)?.as_bytes().unwrap_or_default().to_vec()))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn parse_record(id: i64, data: &[u8], version: u32) -> Result<Record> {
    let mut value: Value = serde_json::from_slice(data)?;
    if version < 2
        && let Some(nodes) = value.pointer_mut("/workflow/nodes").and_then(Value::as_array_mut)
    {
        // Sin esto el modelo elegido se perdería en silencio.
        for kind in nodes.iter_mut().filter_map(|n| n.get_mut("kind")?.as_object_mut()) {
            if let Some(model) = kind.remove("model") {
                kind.insert("engine".into(), json!({ "backend": "claude", "model": model }));
            }
        }
    }
    let record: Record = serde_json::from_value(value)?;
    ensure!(i64::from(record.workflow.id.0) == id, "el identificador no coincide");
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(dir: &Path) -> (Store, Saved) {
        Store::open(dir, usize::MAX >> 1).unwrap()
    }

    #[test]
    fn events_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let event = |seq| Event {
            seq,
            at: 0,
            workflow: None,
            node: None,
            kind: stardust_core::EventKind::System,
            message: String::new(),
        };
        let events: Vec<_> = (1..=MAX_EVENTS + 10).map(event).collect();
        open(dir.path()).0.save(std::iter::empty(), &[], &events, false).unwrap();
        let saved = open(dir.path()).1;
        assert_eq!((saved.events.len() as u64, saved.events[0].seq), (MAX_EVENTS, 11));
        assert_eq!((saved.running, saved.next_event), (false, MAX_EVENTS + 11));
    }

    /// Fila escrita por la versión 1, tal cual.
    const V1: &str = r#"{"workflow":{"id":4,"spec":{"name":"Demo","repo":"/r","base_branch":"main","edges":[{"from":"plan","to":"gate","label":""}]},"nodes":[{"id":"plan","name":"Planner","role":"planner","kind":{"type":"agent","prompt":"x","model":"sonnet"},"status":"verified","attempt":1,"started_at":1,"ended_at":2,"steps":[],"tokens":0,"cost_usd":0.0,"diff":{"files":0,"added":0,"removed":0},"commit":"c1","summary":"","error":null,"log_lines":3,"directives":[]},{"id":"gate","name":"Gate","role":"gate","kind":{"type":"gate"},"status":"checkpoint","attempt":1,"started_at":1,"ended_at":null,"steps":[],"tokens":0,"cost_usd":0.0,"diff":{"files":0,"added":0,"removed":0},"commit":"c1","summary":"","error":null,"log_lines":0,"directives":[]}],"created_at":0},"base":"b","node_bases":{"plan":"b"}}"#;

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
            let kind = serde_json::to_value(&saved.records[0].workflow.nodes[0].spec.kind).unwrap();
            assert_eq!(kind["engine"], json!({ "backend": "claude", "model": "sonnet" }));
            assert_eq!(saved.next_workflow, 8, "no reutiliza el número del que no se pudo leer");
            assert_eq!(saved.warnings.len(), warnings, "se avisa una vez");
            let kept = rows(&store.db, "SELECT id, data FROM unreadable").unwrap();
            assert_eq!(kept, [(6, vec![0xff, 0]), (7, b"{\"raro\":1}".to_vec())]);
        }
    }

    #[test]
    fn unusable_database_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let garbage = "esto no es SQLite ".repeat(100);
        std::fs::write(dir.path().join("stardust.db"), &garbage).unwrap();
        let (store, saved) = open(dir.path());
        assert!(saved.records.is_empty() && saved.warnings[0].contains("apartado-1"));
        let aside = std::fs::read_to_string(dir.path().join("stardust.db.apartado-1")).unwrap();
        assert_eq!(aside, garbage);

        store.db.pragma_update(None, "user_version", 99).unwrap();
        drop(store);
        let (_, saved) = open(dir.path());
        assert!(saved.warnings[0].contains("más nueva"));
        assert!(dir.path().join("stardust.db.apartado-2").exists());
    }
}
