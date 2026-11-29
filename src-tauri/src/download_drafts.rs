use crate::{engine::format_label, model::web_url};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::Value;

const MAX_DRAFT_BYTES: usize = 16 * 1024 * 1024;
const STORAGE_ERROR: &str = "无法切换下载草稿。";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DraftSummary {
    id: i64,
    title: String,
    parked_at: i64,
    items: u32,
    failures: u32,
    playlists: u32,
}

#[derive(Serialize)]
pub(crate) struct DraftSwitch {
    active: Option<String>,
    parked: Vec<DraftSummary>,
}

#[derive(Serialize)]
pub(crate) struct DraftRemoval {
    removed: usize,
    parked: Vec<DraftSummary>,
}

pub(crate) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS parked_download_drafts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            payload TEXT NOT NULL,
            title TEXT NOT NULL,
            parked_at INTEGER NOT NULL,
            items INTEGER NOT NULL,
            failures INTEGER NOT NULL,
            playlists INTEGER NOT NULL
         );",
    )
}

pub(crate) fn check_size(payload: Option<&str>) -> Result<(), String> {
    if payload.is_some_and(|value| value.len() > MAX_DRAFT_BYTES) {
        return Err("下载草稿超过保存容量。".into());
    }
    Ok(())
}

pub(crate) fn parked(db: &Connection) -> rusqlite::Result<Vec<DraftSummary>> {
    let mut statement = db.prepare(
        "SELECT id, title, parked_at, items, failures, playlists
         FROM parked_download_drafts ORDER BY id DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(DraftSummary {
            id: row.get(0)?,
            title: row.get(1)?,
            parked_at: row.get(2)?,
            items: row.get(3)?,
            failures: row.get(4)?,
            playlists: row.get(5)?,
        })
    })?;
    rows.collect()
}

pub(crate) fn remove(db: &mut Connection, ids: &[i64]) -> Result<DraftRemoval, String> {
    if ids.is_empty() || ids.iter().any(|id| *id <= 0) {
        return Err("请选择要删除的暂存草稿。".into());
    }
    let error = |_| "无法删除暂存的下载草稿。".to_owned();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let removed = {
        let mut delete = tx
            .prepare_cached("DELETE FROM parked_download_drafts WHERE id = ?1")
            .map_err(error)?;
        let mut removed = 0;
        for id in ids {
            removed += delete.execute([id]).map_err(error)?;
        }
        removed
    };
    let parked = parked(&tx).map_err(error)?;
    tx.commit().map_err(error)?;
    Ok(DraftRemoval { removed, parked })
}

pub(crate) fn switch(
    db: &mut Connection,
    target: Option<i64>,
    current: Option<&str>,
) -> Result<DraftSwitch, String> {
    let error = |_| STORAGE_ERROR.to_owned();
    check_size(current)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(error)?;
    let active: Option<String> = if let Some(id) = target {
        Some(
            tx.query_row(
                "SELECT payload FROM parked_download_drafts WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?
            .ok_or("这份暂存草稿已不可用。")?,
        )
    } else {
        None
    };
    let previous: Option<String> = match current {
        Some(payload) => Some(payload.to_owned()),
        None => tx
            .query_row(
                "SELECT payload FROM download_draft WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(error)?,
    };
    if let Some(payload) = &previous {
        let draft: Value = serde_json::from_str(payload).map_err(|_| "无法读取当前下载草稿。")?;
        let title = draft["playlists"][0]["title"]
            .as_str()
            .or_else(|| draft["items"][0]["title"].as_str())
            .and_then(|value| format_label(value, 120))
            .or_else(|| {
                web_url(draft["urls"][0].as_str()?)
                    .and_then(|url| url.host_str().map(str::to_owned))
            })
            .unwrap_or_else(|| "下载草稿".into());
        let count = |key: &str| draft[key].as_array().map_or(0, |rows| rows.len() as u32);
        tx.execute(
            "INSERT INTO parked_download_drafts (payload, title, parked_at, items, failures, playlists)
             VALUES (?1, ?2, unixepoch(), ?3, ?4, ?5)",
            rusqlite::params![payload, title, count("items"), count("failures"), count("playlists")],
        )
        .map_err(error)?;
    }
    if let (Some(id), Some(payload)) = (target, active.as_ref()) {
        tx.execute(
            "INSERT INTO download_draft (id, payload) VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
            [payload],
        )
        .map_err(error)?;
        tx.execute("DELETE FROM parked_download_drafts WHERE id = ?1", [id])
            .map_err(error)?;
    } else {
        tx.execute("DELETE FROM download_draft WHERE id = 1", [])
            .map_err(error)?;
    }
    let parked = parked(&tx).map_err(error)?;
    tx.commit().map_err(error)?;
    Ok(DraftSwitch { active, parked })
}
