use super::{subscription_check::DecisionRow, Queue, SubscriptionScanEnd};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

const RETAINED_RUNS: i64 = 30;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum CheckStatus {
    Complete,
    Partial,
    Failed,
    RateLimited,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Summary {
    pub checked_at: u64,
    pub status: CheckStatus,
    pub scanned: usize,
    pub added: usize,
    pub reused: usize,
    pub filtered: usize,
    pub below_engagement: usize,
    pub waiting_live: usize,
    pub end: Option<SubscriptionScanEnd>,
    pub message: Option<String>,
    pub rate_limited_until: Option<u64>,
    pub batch_id: Option<String>,
    pub row_count: usize,
}

#[derive(Serialize)]
pub(crate) struct Entry {
    id: i64,
    #[serde(flatten)]
    summary: Summary,
}

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS subscription_runs (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             subscription_id TEXT NOT NULL,
             summary TEXT NOT NULL,
             rows TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS subscription_runs_by_source
             ON subscription_runs (subscription_id, id DESC);",
    )
}

pub(super) fn insert(
    db: &Transaction<'_>,
    subscription_id: &str,
    summary: &str,
    rows: &str,
) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO subscription_runs (subscription_id, summary, rows) VALUES (?1, ?2, ?3)",
        (subscription_id, summary, rows),
    )?;
    db.execute(
        "DELETE FROM subscription_runs WHERE subscription_id = ?1 AND id NOT IN (
             SELECT id FROM subscription_runs WHERE subscription_id = ?1 ORDER BY id DESC LIMIT ?2
         )",
        (subscription_id, RETAINED_RUNS),
    )?;
    Ok(())
}

pub(super) fn delete(db: &Transaction<'_>, subscription_id: &str) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM subscription_runs WHERE subscription_id = ?1",
        [subscription_id],
    )?;
    Ok(())
}

impl Queue {
    pub(crate) fn subscription_runs(&self, subscription_id: &str) -> Result<Vec<Entry>, String> {
        let raw = {
            let runtime = self.state.lock().expect("queue lock");
            let read = || -> rusqlite::Result<Vec<(i64, String)>> {
                let mut query = runtime.db.prepare(
                    "SELECT id, summary FROM subscription_runs WHERE subscription_id = ?1 ORDER BY id DESC LIMIT ?2",
                )?;
                let records = query.query_map((subscription_id, RETAINED_RUNS), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
                records.collect()
            };
            read().map_err(read_error)?
        };
        raw.into_iter()
            .map(|(id, summary)| {
                let summary = serde_json::from_str(&summary).map_err(read_error)?;
                Ok(Entry { id, summary })
            })
            .collect()
    }

    pub(crate) fn subscription_run_rows(
        &self,
        subscription_id: &str,
        id: i64,
    ) -> Result<Vec<DecisionRow>, String> {
        let raw: Option<String> = self
            .state
            .lock()
            .expect("queue lock")
            .db
            .query_row(
                "SELECT rows FROM subscription_runs WHERE subscription_id = ?1 AND id = ?2",
                (subscription_id, id),
                |row| row.get(0),
            )
            .optional()
            .map_err(read_error)?;
        let raw = raw.ok_or("这次检查记录已移除。请刷新列表。")?;
        serde_json::from_str(&raw).map_err(read_error)
    }
}

fn read_error(error: impl std::fmt::Display) -> String {
    format!("无法读取订阅检查记录。{error}")
}
