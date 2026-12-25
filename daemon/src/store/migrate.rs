use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use stardust_core::{Backend, Engine, Failure, Notice, Problem};

use stardust_runtime::tool_kind;

use super::rows;

pub mod runs;
pub mod tables;

pub fn renames(db: &Connection) -> Result<()> {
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

pub fn notices(db: &Connection) -> Result<()> {
    for (seq, data) in rows(db, "SELECT seq, data FROM events")? {
        let Ok(mut event) = serde_json::from_slice::<Value>(&data) else { continue };
        let fault = event["kind"] == "fault";
        let tool = event["kind"] == "tool";
        let Some(all) = event.as_object_mut() else { continue };
        let Some(Value::String(text)) = all.remove("message") else { continue };
        let notice = match text.split_once(": ") {
            Some((name, detail)) if tool && !name.contains(' ') => {
                Notice::Tool { tool: name.into(), detail: detail.into() }
            }
            _ => notice(&text, fault),
        };
        all.insert("notice".into(), json!(notice));
        let mut update = db.prepare_cached("UPDATE events SET data = ? WHERE seq = ?")?;
        update.execute(params![event.to_string(), seq])?;
    }
    for (id, data) in rows(db, "SELECT id, data FROM sessions")? {
        let Ok(mut record) = serde_json::from_slice::<Value>(&data) else { continue };
        let entries = record.pointer_mut("/conversation/entries").and_then(Value::as_array_mut);
        for entry in entries.into_iter().flatten().filter_map(Value::as_object_mut) {
            let kind = entry.get("type").and_then(Value::as_str).unwrap_or_default().to_owned();
            if !matches!(&kind[..], "problem" | "note") {
                continue;
            }
            let Some(Value::String(text)) = entry.remove("text") else { continue };
            if kind == "problem" {
                entry.insert("failure".into(), json!(failure(&text)));
            } else {
                entry.insert("notice".into(), json!(notice(&text, false)));
            }
        }
        db.execute("UPDATE sessions SET data = ? WHERE id = ?", params![record.to_string(), id])?;
    }
    Ok(())
}

pub fn steps(db: &Connection) -> Result<()> {
    for (id, data) in rows(db, "SELECT id, data FROM sessions")? {
        let Ok(mut record) = serde_json::from_slice::<Value>(&data) else { continue };
        let entries = record.pointer_mut("/conversation/entries").and_then(Value::as_array_mut);
        entries.into_iter().flatten().filter(|e| e["type"] == "step").for_each(step_kind);
        db.execute("UPDATE sessions SET data = ? WHERE id = ?", params![record.to_string(), id])?;
    }
    Ok(())
}

pub fn step_kind(step: &mut Value) {
    let kind = step["tool"].as_str().map(tool_kind);
    if let (Some(kind), Some(step)) = (kind, step.as_object_mut()) {
        step.insert("kind".into(), json!(kind));
    }
}

pub fn spent(db: &Connection) -> Result<()> {
    for (id, data) in rows(db, "SELECT id, data FROM sessions")? {
        let Ok(mut record) = serde_json::from_slice::<Value>(&data) else { continue };
        record.get_mut("session").into_iter().for_each(|s| unknown(s, &["cost_usd"]));
        record.get_mut("conversation").into_iter().for_each(conversation);
        db.execute("UPDATE sessions SET data = ? WHERE id = ?", params![record.to_string(), id])?;
    }
    for (row, data) in rows(db, "SELECT rowid, data FROM subagents")? {
        let Ok(mut talk) = serde_json::from_slice::<Value>(&data) else { continue };
        conversation(&mut talk);
        db.execute(
            "UPDATE subagents SET data = ? WHERE rowid = ?",
            params![talk.to_string(), row],
        )?;
    }
    Ok(())
}

fn conversation(talk: &mut Value) {
    let entries = talk.get_mut("entries").and_then(Value::as_array_mut);
    entries.into_iter().flatten().filter(|e| e["type"] == "step").for_each(tool_call);
    let turns = talk.get_mut("turns").and_then(Value::as_array_mut);
    let ends = turns.into_iter().flatten().filter_map(|turn| turn.get_mut("ended"));
    ends.for_each(|end| unknown(end, &["cost_usd"]));
}

pub fn unknown(value: &mut Value, amounts: &[&str]) {
    let Some(all) = value.as_object_mut() else { return };
    for amount in amounts {
        if all.get(*amount).and_then(Value::as_f64) == Some(0.) {
            all.insert((*amount).into(), Value::Null);
        }
    }
}

pub fn tool_call(step: &mut Value) {
    let Some(all) = step.as_object_mut() else { return };
    let (failed, status) = (all.remove("failed"), all.remove("status"));
    let failed = match status.as_ref().and_then(Value::as_str) {
        Some("ok") => Some(false),
        Some("failed") => Some(true),
        _ => failed.and_then(|failed| failed.as_bool()),
    };
    let at = all.remove("ended_at");
    all.insert("ended".into(), json!(failed.map(|failed| json!({ "at": at, "failed": failed }))));
}

pub fn node_error(node: &mut Value) {
    let Some(text) = node["error"].as_str() else { return };
    let rejected = node["kind"]["type"] == "gate"
        && node["status"] == "failed"
        && node["commit"].is_string()
        && failure(text) == Failure::other(text);
    node["error"] = if rejected {
        json!(Failure::from(Problem::Rejected { reason: text.into() }))
    } else {
        json!(failure(text))
    };
}

fn failure(text: &str) -> Failure {
    let problem = match text {
        "detenido por ti" => Problem::Stopped,
        "cancelado" => Problem::Cancelled,
        "interrumpido al detenerse el daemon" | "interrumpido por el daemon" => {
            Problem::Interrupted
        }
        "necesita que decidas para continuar" => Problem::NeedsDecision,
        "Stardust se cerró a mitad. Escribe para seguir donde estaba." => Problem::StardustClosed,
        "El agente se ha cerrado a mitad." => Problem::AgentClosed,
        _ => return Failure::other(text),
    };
    problem.into()
}

fn notice(text: &str, fault: bool) -> Notice {
    match text {
        "aprobado" => Notice::Approved,
        "de nuevo en cola" => Notice::Requeued,
        "terminado" => Notice::Finished,
        "detenido por ti" => Notice::Stopped,
        "esperando aprobación" => Notice::AwaitingApproval,
        "ejecución reanudada" => Notice::Running,
        "ejecución en pausa" => Notice::Paused,
        "sesión archivada" => Notice::SessionArchived,
        "sesión recuperada" => Notice::SessionRestored,
        "el turno ha fallado" => Notice::TurnFailed,
        "se ha agotado el uso de la cuenta" => Notice::LimitReached,
        "retirado" => Notice::Retired,
        "retirado: sus cambios siguen en la rama" => Notice::RetiredKeepingBranch,
        "Has parado aquí." => Notice::TurnStopped,
        "demasiadas llamadas seguidas: algunas no se muestran" => Notice::ToolsSkipped,
        "demasiadas llamadas: las siguientes solo salen en el nodo" => Notice::ToolsHidden,
        _ if text.starts_with("No se ha podido recuperar la conversación del agente") => {
            Notice::AgentReplaced
        }
        _ => with_detail(text, fault),
    }
}

fn with_detail(text: &str, fault: bool) -> Notice {
    if let Some(started) = started(text) {
        return started;
    }
    let merged = |rest: &str| {
        let (base, commit) = rest.split_once(": ")?;
        Some(Notice::Merged { base: base.into(), commit: commit.into() })
    };
    let Some((head, detail)) = text.split_once(": ") else {
        let base = text.strip_prefix("Cambios fusionados en ").and_then(|t| t.strip_suffix('.'));
        return match base {
            Some(base) => Notice::Merged { base: base.into(), commit: String::new() },
            None if fault => Notice::Failed(failure(text)),
            None => Notice::Text { text: text.into() },
        };
    };
    let owned = detail.to_owned();
    match head {
        "job creado" => Notice::JobCreated { name: owned },
        "rechazado" => Notice::Rejected { reason: owned },
        "respuesta" => Notice::Answered { text: owned },
        "sesión abierta" => Notice::SessionOpened { title: owned },
        "conversación borrada" => Notice::ConversationDeleted { title: owned },
        "pull request abierto" | "Pull request abierto" => Notice::PullRequest { url: owned },
        "pull request fusionado" => Notice::PullRequestMerged { url: owned },
        "pull request cerrado sin fusionar" => Notice::PullRequestClosed { url: owned },
        "pull request abierto de nuevo" => Notice::PullRequestReopened { url: owned },
        _ if fault => Notice::Failed(failure(text)),
        _ => text
            .strip_prefix("fusionado en ")
            .and_then(merged)
            .unwrap_or_else(|| Notice::Text { text: text.into() }),
    }
}

fn started(text: &str) -> Option<Notice> {
    let (what, attempt) = text.strip_suffix(')')?.rsplit_once(" (")?;
    let attempt = attempt.parse().ok()?;
    if what == "preparando la revisión" {
        return Some(Notice::PreparingReview { attempt });
    }
    let engine = match what.strip_prefix("iniciado")? {
        "" => None,
        rest => {
            let rest = rest.strip_prefix(" con ")?;
            let found = |b: &Backend| rest.strip_prefix(b.label())?.strip_prefix(' ');
            let (backend, model) = Backend::ALL.iter().find_map(|b| Some((*b, found(b)?)))?;
            Some(Engine::new(backend, Some(model).filter(|m| *m != "(modelo predeterminado)")))
        }
    };
    Some(Notice::Started { engine, attempt })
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
