use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use stardust_core::{Event, NodeId, Workflow};

use crate::config;

const MAX_EVENTS: u64 = 5000;
const SCHEMA: u32 = 1;

/// Un workflow y los commits de partida, que hacen falta para calcular sus diffs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub workflow: Workflow,
    /// Commit de la rama base del que parten todas las raíces: `base..gate` es lo que se fusiona.
    pub base: Option<String>,
    /// Commit de partida del último intento terminado de cada nodo.
    pub node_bases: BTreeMap<NodeId, String>,
}

pub struct Store {
    db: Connection,
    _lock: std::fs::File,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        config::private_dir(dir)?;
        let lock = config::lock(&dir.join("lock"))?;
        let db = Connection::open(dir.join("stardust.db"))?;
        let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(version <= SCHEMA, "la base de datos es de una versión más nueva de Stardust");
        db.execute_batch(&format!(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -512;
             CREATE TABLE IF NOT EXISTS workflows (id INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             PRAGMA user_version = {SCHEMA};"
        ))?;
        Ok(Self { db, _lock: lock })
    }

    pub fn records(&self) -> Result<Vec<Record>> {
        let mut query = self.db.prepare("SELECT id, data FROM workflows ORDER BY id")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?;
        rows.map(|row| {
            let (id, data) = row?;
            serde_json::from_str(&data).with_context(|| format!("workflow {id} ilegible"))
        })
        .collect()
    }

    /// Los `count` últimos eventos, del más antiguo al más reciente.
    pub fn events(&self, count: usize) -> Result<Vec<Event>> {
        let mut query = self.db.prepare("SELECT data FROM events ORDER BY seq DESC LIMIT ?")?;
        let rows = query.query_map([count as i64], |r| r.get::<_, String>(0))?;
        let mut events =
            rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect::<Result<Vec<Event>>>()?;
        events.reverse();
        Ok(events)
    }

    pub fn running(&self) -> Result<bool> {
        let mut query = self.db.prepare("SELECT 1 FROM settings WHERE key = 'paused'")?;
        Ok(!query.exists([])?)
    }

    /// Guarda todo o nada.
    pub fn save<'a>(
        &mut self,
        records: impl Iterator<Item = &'a Record>,
        events: &[Event],
        running: bool,
    ) -> Result<()> {
        let tx = self.db.transaction()?;
        for r in records {
            tx.prepare_cached("INSERT OR REPLACE INTO workflows VALUES (?, ?)")?
                .execute(params![r.workflow.id.0, serde_json::to_string(r)?])?;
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
}

#[test]
fn events_are_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(&dir.path().join("data")).unwrap();
    let event = |seq| Event {
        seq,
        at: 0,
        workflow: None,
        node: None,
        kind: stardust_core::EventKind::System,
        message: String::new(),
    };
    let events: Vec<_> = (1..=MAX_EVENTS + 10).map(event).collect();
    store.save(std::iter::empty(), &events, false).unwrap();
    let kept = store.events(usize::MAX >> 1).unwrap();
    assert_eq!((kept.len() as u64, kept[0].seq), (MAX_EVENTS, 11));
    assert!(!store.running().unwrap());
}
