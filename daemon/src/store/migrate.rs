use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::rows;

pub fn tables(db: &Connection) -> Result<()> {
    let exists = |table: &str| -> Result<bool> {
        let sql = "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?";
        Ok(db.query_row(sql, [table], |r| r.get::<_, i64>(0))? > 0)
    };
    if exists("workflows")? {
        db.execute("ALTER TABLE workflows RENAME TO jobs", [])?;
    }
    if exists("projects")? {
        db.execute("ALTER TABLE projects ADD COLUMN defaults TEXT NOT NULL DEFAULT '{}'", [])?;
    }
    Ok(())
}

pub fn events(db: &Connection) -> Result<()> {
    for (seq, data) in rows(db, "SELECT seq, data FROM events")? {
        let Ok(mut event) = serde_json::from_slice::<Value>(&data) else { continue };
        let Some(all) = event.as_object_mut() else { continue };
        let (job, node) = (all.remove("workflow"), all.remove("node"));
        let about = match job {
            Some(job) if job.is_number() => json!({ "type": "job", "job": job, "node": node }),
            _ => json!({ "type": "system" }),
        };
        all.insert("about".into(), about);
        let mut update = db.prepare_cached("UPDATE events SET data = ? WHERE seq = ?")?;
        update.execute(params![event.to_string(), seq])?;
    }
    Ok(())
}

pub fn sessions(db: &Connection, data_dir: &Path) -> Result<()> {
    for (id, data) in rows(db, "SELECT id, data FROM sessions ORDER BY id")? {
        let Ok(mut record) = serde_json::from_slice::<Value>(&data) else { continue };
        let Some(worktree) = split(id, &mut record, data_dir) else { continue };
        db.execute("INSERT OR REPLACE INTO worktrees VALUES (?, ?)", params![id, worktree])?;
        db.execute("UPDATE sessions SET data = ? WHERE id = ?", params![record.to_string(), id])
            .context("no se pudo actualizar una sesión")?;
    }
    db.execute(
        "INSERT OR REPLACE INTO settings
         SELECT 'last_worktree', value FROM settings WHERE key = 'last_session'",
        [],
    )?;
    Ok(())
}

fn split(id: i64, record: &mut Value, data_dir: &Path) -> Option<String> {
    let all = record.as_object_mut()?;
    let (base, tip) = (all.remove("base")?, all.remove("tip")?);
    let prepared = all.remove("prepared")?.as_bool()?;
    let session = all.get_mut("session")?.as_object_mut()?;
    let mut take = |key: &str| session.remove(key).unwrap_or(Value::Null);
    let (repo, base_branch, diff) = (take("repo"), take("base_branch"), take("diff"));
    let (status, delivered, _) = (take("status"), take("delivered"), take("project"));
    let (commit, _, _) = (take("commit"), take("branch"), take("worktree"));
    let created_at = session.get("created_at")?.clone();
    let path = data_dir.join("worktrees").join(format!("sesion-{id}"));
    let changed = diff["files"].as_u64()? > 0;
    let interrupted = status == "working";
    session.insert("worktree".into(), json!(id));
    session.insert("archived".into(), json!(false));
    session.insert("status".into(), json!(if interrupted { "working" } else { "done" }));
    let deliveries: Vec<_> = delivered
        .as_str()
        .into_iter()
        .map(|result| {
            let pull = result.starts_with("https://");
            json!({
                "commit": if pull { commit.clone() } else { json!(result) },
                "at": created_at,
                "by": null,
                "kind": if pull { "pull_request" } else { "merge" },
                "result": result,
                "state": if pull { "open" } else { "merged" },
            })
        })
        .filter(|d| d["commit"].is_string())
        .collect();
    let worktree = json!({
        "id": id,
        "repo": repo,
        "path": path.to_str()?,
        "branch": format!("stardust/sesion-{id}"),
        "base_branch": base_branch,
        "base": base,
        "tip": tip,
        "diff": diff,
        "status": match (prepared, changed) {
            (true, _) => "free",
            (false, true) => "retired",
            (false, false) => "pending",
        },
        "ready": prepared,
        "unsaved": interrupted && prepared,
        "deliveries": deliveries,
        "created_at": created_at,
    });
    Some(worktree.to_string())
}
