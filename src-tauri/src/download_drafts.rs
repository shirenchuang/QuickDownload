use crate::{engine::format_label, model::web_url};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    inbox_links: Vec<(i64, String)>,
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
            playlists INTEGER NOT NULL,
            inbox_links TEXT NOT NULL DEFAULT '[]'
         );",
    )?;
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
    let has_inbox_links: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('parked_download_drafts') WHERE name = 'inbox_links')",
        [],
        |row| row.get(0),
    )?;
    if has_inbox_links {
        return tx.commit();
    }
    tx.execute_batch(
        "ALTER TABLE parked_download_drafts ADD COLUMN inbox_links TEXT NOT NULL DEFAULT '[]';",
    )?;
    {
        let mut find = tx.prepare(
            "SELECT id, payload FROM parked_download_drafts WHERE id > ?1 ORDER BY id LIMIT 1",
        )?;
        let mut save =
            tx.prepare("UPDATE parked_download_drafts SET inbox_links = ?2 WHERE id = ?1")?;
        let mut previous = 0i64;
        while let Some((id, payload)) = find
            .query_row([previous], |row| {
                Ok((row.get(0)?, row.get::<_, String>(1)?))
            })
            .optional()?
        {
            previous = id;
            if let Ok(draft) = serde_json::from_str(&payload) {
                let links = inbox_links(&draft);
                if !links.is_empty() {
                    save.execute(rusqlite::params![id, json!(links).to_string()])?;
                }
            }
        }
    }
    tx.commit()
}

fn inbox_links(draft: &Value) -> Vec<(i64, &str)> {
    let Some(ids) = draft["inboxIds"].as_array() else {
        return Vec::new();
    };
    let positions: BTreeSet<_> = ["itemPositions", "playlistPositions"]
        .into_iter()
        .filter_map(|field| draft[field].as_array())
        .flatten()
        .filter_map(|entry| usize::try_from(entry[1].as_u64()?).ok()?.checked_sub(1))
        .collect();
    positions
        .into_iter()
        .filter_map(|index| {
            let id = ids.get(index)?.as_i64().filter(|id| *id > 0)?;
            let url = draft["urls"][index]
                .as_str()
                .filter(|url| web_url(url).is_some())?;
            Some((id, url))
        })
        .collect()
}

pub(crate) fn check_size(payload: Option<&str>) -> Result<(), String> {
    if payload.is_some_and(|value| value.len() > MAX_DRAFT_BYTES) {
        return Err("下载草稿超过保存容量。".into());
    }
    Ok(())
}

pub(crate) fn parked(db: &Connection) -> rusqlite::Result<Vec<DraftSummary>> {
    let mut statement = db.prepare(
        "SELECT id, title, parked_at, items, failures, playlists, inbox_links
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
            inbox_links: serde_json::from_str(&row.get::<_, String>(6)?).unwrap_or_default(),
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
            "INSERT INTO parked_download_drafts (payload, title, parked_at, items, failures, playlists, inbox_links)
             VALUES (?1, ?2, unixepoch(), ?3, ?4, ?5, ?6)",
            rusqlite::params![
                payload, title, count("items"), count("failures"), count("playlists"),
                json!(inbox_links(&draft)).to_string(),
            ],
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrated_and_new_parked_drafts_index_only_sources_with_results() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE download_draft (id INTEGER PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE parked_download_drafts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                payload TEXT NOT NULL,
                title TEXT NOT NULL,
                parked_at INTEGER NOT NULL,
                items INTEGER NOT NULL,
                failures INTEGER NOT NULL,
                playlists INTEGER NOT NULL
             );",
        )
        .unwrap();
        let draft = json!({
            "version": 2,
            "items": [{"title": "课程"}],
            "playlists": [{"title": "后续合集", "nextStart": 101}],
            "failures": [{"position": 2, "message": "稍后重试"}],
            "itemPositions": [["course-id", 1], ["repeated", 1]],
            "playlistPositions": [["https://example.test/series", 3]],
            "inboxIds": [4, 18, 22],
            "urls": ["https://example.test/course", "https://example.test/retry", "https://example.test/series"],
        })
        .to_string();
        db.execute(
            "INSERT INTO parked_download_drafts VALUES (7, ?1, '旧草稿', 1796123000, 1, 1, 1)",
            [&draft],
        )
        .unwrap();
        db.execute(
            "INSERT INTO parked_download_drafts VALUES (8, 'invalid', '受损草稿', 1796123001, 0, 0, 0)",
            [],
        )
        .unwrap();
        initialize(&db).unwrap();
        initialize(&db).unwrap();
        let expected = json!([
            [4, "https://example.test/course"],
            [22, "https://example.test/series"]
        ]);
        let listed = json!(parked(&db).unwrap());
        assert!(listed[0].get("inboxLinks").is_none());
        assert_eq!(listed[1]["inboxLinks"], expected);
        let moved = switch(&mut db, Some(7), Some(&draft)).unwrap();
        assert_eq!(moved.active.as_deref(), Some(draft.as_str()));
        let listed = json!(moved.parked);
        assert_eq!(listed[0]["inboxLinks"], expected);
        assert_eq!(listed[0]["failures"], 1);
    }
}
