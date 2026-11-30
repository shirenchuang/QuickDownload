use crate::{
    archive::{self, ArchiveInfo, ImportReport},
    diagnostics::{DiagnosticReport, DiagnosticStage, DiagnosticTrace, TraceBuilder, WebsiteRecovery},
    engine::{
        probe_http_status, published_dir, safe_component, select_output, staging_dir,
        DownloadOutcome, Tools, Update,
    },
    model::{
        audio_preference::AudioPreference, web_url, Analysis, BatchMergeRequest, BatchSubmission,
        DownloadBatch, DownloadOptions, DownloadStep, DownloadStepKind, FolderBy, FolderPart,
        MediaItem, Mode, Settings, Snapshot, Status, SubscriptionOrigin, SubtitleChoice,
        SubtitleSelection, Task,
    },
    output_folders::{self, DestinationCheck, Reservations, DESTINATION_UNAVAILABLE},
    site_limits::{self, SiteLimits},
    subscriptions::{
        destination::Destination as SubscriptionDestination,
        live::{self as subscription_live, Disposition as LiveDisposition},
        now_seconds, NewSubscription, Subscription, SubscriptionRules, SubscriptionScan,
        SubscriptionScanEnd, SubscriptionView,
    },
    task_notifications::{self, Summary as NotificationSummary, Work},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{watch, Notify};
use uuid::Uuid;

pub(crate) const MAX_SCHEDULED_AT: u64 = 253_402_300_799;

mod attachment_recovery;
mod automatic_transcription;
mod batch_merge;
#[cfg(test)]
mod batch_merge_tests;
#[cfg(test)]
mod batch_results_tests;
mod destinations;
mod guided_retry;
pub(crate) mod library_matches;
pub(crate) mod manual_transcription;
#[cfg(test)]
mod network_retry_tests;
#[cfg(test)]
mod notification_tests;
mod pending_move;
pub(crate) mod pending_preset;
#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod shutdown_tests;
#[cfg(test)]
mod site_limit_tests;
mod site_probe;
mod subscription_check;
mod subscription_files;
mod subscription_runs;
mod task_files;
pub(crate) use attachment_recovery::{
    attachment_recovery_with_files, recovery_tasks_by_source, verified_attachment_recovery,
    AttachmentRecoveryStatus,
};
use batch_merge::BatchMergePreview;
use destinations::DestinationState;
pub(crate) use guided_retry::{GuidedRetryPreview, GuidedRetryRequest, GuidedRetryResult};
pub(crate) use pending_move::{
    PendingMove, PendingMovePlan, PendingMoveProgress, PendingMoveReceipt,
};
use site_probe::SiteProbe;
pub(crate) use site_probe::{SiteProbeResult, SiteRequestError};
pub(crate) use subscription_check::{
    DecisionRow as SubscriptionDecisionRow, Preview as SubscriptionPreview,
    PreviewRequest as SubscriptionPreviewRequest,
};
pub(crate) use subscription_files::{SubscriptionFilePreview, SubscriptionFileResult};
pub(crate) use subscription_runs::Entry as SubscriptionRun;
pub(crate) use task_files::{TaskFilePreview, TaskFileResult};

#[derive(Clone)]
pub struct Queue {
    state: Arc<Mutex<Runtime>>,
    pub tools: Tools,
}

enum RetryMedia {
    Refreshed(MediaItem),
    Replacement(MediaItem),
}

#[derive(Debug, Default, Serialize)]
pub struct EnqueueResult {
    pub added: usize,
    pub skipped: Vec<SkippedDownload>,
    #[serde(rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(rename = "batchId", skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub reused: usize,
    #[serde(rename = "mergeId", skip_serializing_if = "Option::is_none")]
    pub merge_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedDownload {
    #[serde(flatten)]
    item: MediaItem,
    existing_task_id: String,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum SelectionAction {
    Prioritize,
    Pause,
    Resume,
    Retry,
    RetryNetwork,
    RetrySiteOnce,
    RestartFromStart,
    Schedule { scheduled_at: u64 },
    ClearSchedule,
}

#[derive(Serialize)]
pub(crate) struct SelectionResult {
    applied: usize,
    skipped: usize,
}

#[derive(Serialize)]
pub(crate) struct WebsiteRetryTask {
    id: String,
    title: String,
}

fn can_pause_running_task(task: &Task) -> bool {
    match task.status {
        Status::Downloading => task.batch_merge.is_some() || task.recording_seconds.is_none(),
        Status::Processing => task.batch_merge.is_some(),
        _ => false,
    }
}

fn can_retry_network_failure(task: &Task) -> bool {
    task.batch_merge.is_none()
        && !task.publish_pending
        && task.recording_seconds.is_none()
        && !crate::live_recording::can_record(&task.options, &task.item)
}

pub(crate) fn can_retry_site_limit(task: &Task) -> bool {
    task.status == Status::Failed
        && task.output_path.is_none()
        && can_retry_network_failure(task)
        && site_limits::site_for_task(task).is_some()
        && retry_trace(task).is_http_rate_limit()
}

pub(crate) fn can_retry_transient_network(task: &Task) -> bool {
    task.status == Status::Failed
        && can_retry_network_failure(task)
        && task
            .diagnostics
            .as_ref()
            .is_some_and(|trace| trace.retryable_network.is_some())
}

fn pause_task(task: &mut Task) {
    task.status = Status::Paused;
    task.speed = None;
    task.eta = None;
}

fn requeue_task(task: &mut Task) {
    if task.status == Status::Failed {
        task.rate_limit_retry_used = false;
        task.network_retry = None;
    }
    task.status = Status::Waiting;
    task.error = None;
    task.diagnostics = None;
}

fn requeue_site_retry(task: &mut Task) {
    requeue_task(task);
    task.rate_limit_retry_used = true;
}

fn matches_website_recovery(
    runtime: &Runtime,
    task: &Task,
    site: &str,
    kind: WebsiteRecovery,
) -> bool {
    task.status == Status::Failed
        && task.output_path.is_none()
        && !task.publish_pending
        && !runtime.workers.contains_key(&task.id)
        && !runtime.moving_tasks.contains(&task.id)
        && site_limits::site_for_task(task).as_deref() == Some(site)
        && retry_trace(task).website_recovery() == Some(kind)
}

fn hold_for_destination(runtime: &mut Runtime, task: &mut Task) {
    Queue::destination_disconnected(runtime, task);
    task.status = Status::Waiting;
    task.waiting_for_destination = true;
    task.error = None;
    task.diagnostics = None;
}

async fn destination_is_offline(target: DestinationCheck) -> bool {
    tauri::async_runtime::spawn_blocking(move || !target.available())
        .await
        .unwrap_or(false)
}

fn validate_schedule_time(at: u64) -> Result<(), String> {
    if at <= now_seconds() || at > MAX_SCHEDULED_AT {
        return Err("请选择晚于当前时间的计划开始时间。".into());
    }
    Ok(())
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuePreview {
    rows: Vec<EnqueuePreviewRow>,
    storage: Vec<output_folders::storage::Location>,
    checks_archive: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_merge: Option<BatchMergePreview>,
}

#[derive(Default)]
pub(crate) struct BatchOptions {
    pub merge: Option<BatchMergeRequest>,
    pub failure_limit: Option<u8>,
    pub success_limit: Option<u32>,
    pub stop_on_archive: bool,
    pub stop_on_filtered: bool,
}

impl BatchOptions {
    pub(crate) fn validate(&self, options: &DownloadOptions) -> Result<(), String> {
        if self
            .failure_limit
            .is_some_and(|limit| !(1..=50).contains(&limit))
        {
            return Err("批次失败阈值须在 1 到 50 次之间".into());
        }
        if self.success_limit == Some(0) {
            return Err("完成数量上限须为大于 0 的整数".into());
        }
        if self.stop_on_archive && self.merge.is_some() {
            return Err("合并任务需要完整的所选成品，请关闭归档暂停后继续".into());
        }
        if options.live_limit_seconds.is_some() && (self.merge.is_some() || self.stop_on_archive) {
            return Err("限时直播录制请单独保存，关闭合并和归档暂停后重试。".into());
        }
        if self.stop_on_filtered {
            if self.merge.is_some() {
                return Err("合并任务需要完整的所选成品，请关闭筛选暂停后继续".into());
            }
            if options.selection.is_empty() {
                return Err("请先设置下载筛选条件".into());
            }
        }
        Ok(())
    }
}

fn stopped_batch(task: &Task, batches: &BTreeMap<String, DownloadBatch>) -> bool {
    task.batch_id
        .as_ref()
        .and_then(|id| batches.get(id))
        .is_some_and(DownloadBatch::stopped)
}

fn attach_download_batch(
    snapshot: &mut Snapshot,
    tasks: &mut [Task],
    mut batch: DownloadBatch,
    skipped: usize,
    reused: usize,
) -> String {
    let first = &tasks[0].item;
    let title = first
        .playlist_title
        .as_deref()
        .filter(|title| {
            !title.trim().is_empty()
                && tasks
                    .iter()
                    .all(|task| task.item.playlist_title.as_deref() == Some(*title))
        })
        .unwrap_or(&first.title);
    batch.title = title.chars().take(100).collect();
    batch.submission = Some(BatchSubmission {
        at: now_seconds(),
        queued: tasks.len(),
        skipped,
        reused,
    });
    assign_download_batch(&mut snapshot.download_batches, tasks, batch)
}

fn assign_download_batch(
    batches: &mut BTreeMap<String, DownloadBatch>,
    tasks: &mut [Task],
    batch: DownloadBatch,
) -> String {
    let id = Uuid::new_v4().to_string();
    for task in tasks {
        task.batch_id = Some(id.clone());
    }
    batches.insert(id.clone(), batch);
    id
}

#[derive(Serialize)]
struct EnqueuePreviewRow {
    key: String,
    title: String,
    source: String,
    destination: String,
    #[serde(rename = "folderName", skip_serializing_if = "Option::is_none")]
    folder_name: Option<String>,
    #[serde(rename = "mediaTags", skip_serializing_if = "Option::is_none")]
    media_tags: Option<crate::media_tags::MediaTags>,
    duplicate: bool,
    #[serde(rename = "existingTaskId", skip_serializing_if = "Option::is_none")]
    existing_task_id: Option<String>,
    #[serde(
        rename = "existingTaskSkippedFragments",
        skip_serializing_if = "std::ops::Not::not"
    )]
    existing_task_skipped_fragments: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    archived: bool,
}

fn ordered_batch_heads(snapshot: &Snapshot) -> HashMap<&str, &str> {
    let mut first = HashMap::new();
    for task in &snapshot.tasks {
        if !matches!(task.status, Status::Waiting | Status::Paused) && !task.status.running() {
            continue;
        }
        if let Some(batch) = task.batch_id.as_deref().filter(|id| {
            snapshot
                .download_batches
                .get(*id)
                .is_some_and(DownloadBatch::keeps_order)
        }) {
            first.entry(batch).or_insert(task.id.as_str());
        }
    }
    first
}

fn next_in_batch_order(task: &Task, first: &HashMap<&str, &str>) -> bool {
    task.batch_id
        .as_deref()
        .and_then(|id| first.get(id))
        .is_none_or(|id| *id == task.id)
}

struct PlannedItem {
    item: MediaItem,
    destination: PathBuf,
    duplicate_id: Option<String>,
    duplicate_skipped_fragments: bool,
}

struct Runtime {
    db: Connection,
    snapshot: Snapshot,
    revision: u64,
    workers: HashMap<String, Worker>,
    moving_tasks: HashSet<String>,
    active_probes: HashMap<String, usize>,
    destination_checks: HashMap<DestinationCheck, DestinationState>,
    checking_subscriptions: HashSet<String>,
    scheduled_wake: Option<(u64, tauri::async_runtime::JoinHandle<()>)>,
    stopping: bool,
    sleep_request: crate::power::SleepRequest,
    task_notifications: NotificationSummary,
    task_notification_signal: Arc<Notify>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskProgress {
    id: String,
    status: Status,
    progress: Option<f64>,
    speed: Option<f64>,
    eta: Option<f64>,
    download_step: Option<DownloadStep>,
    recording_seconds: Option<f64>,
    next_live_check_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    automatic_transcription_progress: Option<crate::batch_transcription::Progress>,
}

struct Worker {
    cancel: watch::Sender<bool>,
    finish_recording: watch::Sender<bool>,
    trace: TraceBuilder,
    site: Option<String>,
    recovery_deadline: Option<u64>,
    network_failure: Option<crate::network_retry::Reason>,
    next_live_check_at: Option<u64>,
}

impl Runtime {
    fn record_task_notifications(&mut self, summary: NotificationSummary) {
        if self.stopping || !self.snapshot.task_notifications || summary.is_empty() {
            return;
        }
        let wake = self.task_notifications.is_empty();
        self.task_notifications.accumulate(summary);
        if wake {
            self.task_notification_signal.notify_one();
        }
    }

    fn prioritize_selection(&mut self, selected: &HashSet<&str>) -> Result<usize, String> {
        let snapshot = &self.snapshot;
        let Some(first_waiting) = snapshot
            .tasks
            .iter()
            .position(|task| task.status == Status::Waiting)
        else {
            return Ok(0);
        };
        let now = now_seconds();
        let statuses: HashMap<_, _> = snapshot
            .tasks
            .iter()
            .map(|task| (task.id.as_str(), task.status))
            .collect();
        let mut next = snapshot.clone();
        let (prioritized, mut remaining): (Vec<_>, Vec<_>) =
            next.tasks.into_iter().partition(|task| {
                selected.contains(task.id.as_str())
                    && ready_to_start(task, &snapshot.site_limits, now)
                    && !task.waiting_for_destination
                    && !self.workers.contains_key(&task.id)
                    && !self.moving_tasks.contains(&task.id)
                    && !stopped_batch(task, &snapshot.download_batches)
                    && !task
                        .batch_id
                        .as_ref()
                        .and_then(|id| snapshot.download_batches.get(id))
                        .is_some_and(DownloadBatch::keeps_order)
                    && merge_ready(task, &statuses)
            });
        let applied = prioritized.len();
        if applied > 0 {
            remaining.splice(first_waiting..first_waiting, prioritized);
            next.tasks = remaining;
            self.commit(next)?;
        }
        Ok(applied)
    }

    fn active_download_sites(&self) -> HashMap<String, usize> {
        let mut active = HashMap::new();
        for site in self
            .workers
            .values()
            .filter_map(|worker| worker.site.as_ref())
        {
            *active.entry(site.clone()).or_default() += 1;
        }
        active
    }

    fn update_sleep_request(&mut self, now: u64) {
        let needed = self.needs_sleep_prevention(now);
        if self.sleep_request.update(needed) {
            self.revision += 1;
        }
    }

    fn needs_sleep_prevention(&self, now: u64) -> bool {
        if self.stopping || !self.snapshot.prevent_idle_sleep {
            return false;
        }
        if !self.workers.is_empty() {
            return true;
        }
        if self.snapshot.paused {
            return false;
        }
        let first = ordered_batch_heads(&self.snapshot);
        self.snapshot.tasks.iter().any(|task| {
            task.status == Status::Waiting
                && !task.waiting_for_destination
                && !self.moving_tasks.contains(&task.id)
                && !stopped_batch(task, &self.snapshot.download_batches)
                && next_in_batch_order(task, &first)
                && task.network_retry.is_some_and(|retry| {
                    retry.at > now
                        && retry.at <= now.saturating_add(crate::network_retry::MAX_DELAY_SECONDS)
                        && ready_at(task, &self.snapshot.site_limits) == Some(retry.at)
                })
        })
    }

    fn commit(&mut self, next: Snapshot) -> Result<(), String> {
        self.commit_archive(next, &[])
    }

    fn commit_archive(&mut self, next: Snapshot, finalized: &[(&str, bool)]) -> Result<(), String> {
        let finalized: Vec<_> = finalized
            .iter()
            .map(|&(id, published)| {
                let record = published
                    && next
                        .tasks
                        .iter()
                        .any(|task| task.id == id && !task.skipped_fragments);
                (id, record)
            })
            .collect();
        self.commit_with(next, |transaction| {
            for (id, record) in finalized {
                archive::finish_pending(transaction, id, record)?;
            }
            Ok(())
        })
    }

    fn commit_with(
        &mut self,
        next: Snapshot,
        write_extra: impl FnOnce(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>,
    ) -> Result<(), String> {
        let payload = serde_json::to_string(&next).map_err(|error| error.to_string())?;
        (|| -> rusqlite::Result<()> {
            let transaction = self.db.transaction()?;
            transaction.execute(
                "INSERT INTO queue_snapshot (id, payload) VALUES (1, ?1) \
                 ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                [payload],
            )?;
            write_extra(&transaction)?;
            transaction.commit()
        })()
        .map_err(|error| format!("无法保存队列。{error}"))?;
        let changes = if self.snapshot.task_notifications && next.task_notifications && !self.stopping
        {
            task_notifications::changes(&self.snapshot.tasks, &next.tasks)
        } else {
            NotificationSummary::default()
        };
        if !next.task_notifications {
            self.task_notifications = NotificationSummary::default();
        }
        self.snapshot = next;
        self.revision += 1;
        self.record_task_notifications(changes);
        Ok(())
    }
}

impl Queue {
    pub fn open(
        database: &Path,
        settings: Settings,
        tools: Tools,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let db = Connection::open(database)?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS queue_snapshot (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS download_draft (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 payload TEXT NOT NULL
             );",
        )?;
        archive::initialize(&db)?;
        crate::download_drafts::initialize(&db)?;
        subscription_runs::initialize(&db)?;
        manual_transcription::initialize(&db)?;
        let saved: Option<String> = db
            .query_row(
                "SELECT payload FROM queue_snapshot WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let mut snapshot = match saved {
            Some(json) => serde_json::from_str(&json)?,
            None => Snapshot {
                tasks: Vec::new(),
                download_batches: BTreeMap::new(),
                subscriptions: Vec::new(),
                site_limits: SiteLimits::new(),
                settings,
                paused: false,
                prevent_idle_sleep: false,
                task_notifications: false,
                sleep_request: None,
            },
        };
        site_limits::prune(&mut snapshot.site_limits, now_seconds());
        let mut recovered = Vec::new();
        for task in &mut snapshot.tasks {
            if matches!(
                task.automatic_transcription,
                Some(crate::automatic_transcription::State::Running)
            ) {
                task.automatic_transcription =
                    Some(crate::automatic_transcription::State::Interrupted);
            }
            if task.status == Status::Done {
                continue;
            }
            let published = published_dir(task);
            if !task.waiting_for_destination && output_folders::owns(task, &published) {
                if let Ok(output) = select_output(task, &published) {
                    if task.options.wants_pack_audio() {
                        let _ = crate::pack_audio::remove_journal(&published);
                    }
                    mark_completed(task, output, &mut snapshot.download_batches);
                    task.diagnostics = None;
                    recovered.push(task.id.clone());
                }
            }
            if task.status.running() {
                task.status = Status::Waiting;
                task.recording_seconds = None;
            }
            task.speed = None;
            task.eta = None;
            if task.status == Status::Failed {
                let can_retry_network = can_retry_network_failure(task);
                let trace = task.diagnostics.get_or_insert_with(|| {
                    DiagnosticTrace::legacy(task.error.as_deref().unwrap_or_default())
                });
                if can_retry_network && trace.retryable_network.is_none() {
                    trace.retryable_network = trace.retryable_http_failure();
                }
                if task.batch_merge.is_none() || task.error.is_none() {
                    task.error = Some(trace.summary());
                }
            }
        }
        let mut runtime = Runtime {
            db,
            snapshot: snapshot.clone(),
            revision: 0,
            workers: HashMap::new(),
            moving_tasks: HashSet::new(),
            active_probes: HashMap::new(),
            destination_checks: HashMap::new(),
            checking_subscriptions: HashSet::new(),
            scheduled_wake: None,
            stopping: false,
            sleep_request: Default::default(),
            task_notifications: Default::default(),
            task_notification_signal: Default::default(),
        };
        let recovered: Vec<_> = recovered.iter().map(|id| (id.as_str(), true)).collect();
        runtime.commit_archive(snapshot, &recovered)?;
        Ok(Self {
            state: Arc::new(Mutex::new(runtime)),
            tools,
        })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().expect("queue lock").snapshot.clone()
    }

    pub(crate) fn read_download_draft(&self) -> rusqlite::Result<Option<String>> {
        self.state
            .lock()
            .expect("queue lock")
            .db
            .query_row(
                "SELECT payload FROM download_draft WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()
    }

    pub(crate) fn store_download_draft(&self, payload: Option<&str>) -> Result<(), String> {
        crate::download_drafts::check_size(payload)?;
        let runtime = self.state.lock().expect("queue lock");
        let result = match payload {
            Some(value) => runtime.db.execute(
                "INSERT INTO download_draft (id, payload) VALUES (1, ?1)
                 ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                [value],
            ),
            None => runtime
                .db
                .execute("DELETE FROM download_draft WHERE id = 1", []),
        };
        result.map(|_| ()).map_err(|_| "无法保存下载草稿。".into())
    }

    pub(crate) fn parked_download_drafts(&self) -> Result<Vec<crate::download_drafts::DraftSummary>, String> {
        let state = self.state.lock().expect("queue lock");
        crate::download_drafts::parked(&state.db).map_err(|_| "无法读取暂存的下载草稿。".into())
    }

    pub(crate) fn remove_parked_download_drafts(
        &self,
        ids: &[i64],
    ) -> Result<crate::download_drafts::DraftRemoval, String> {
        let mut state = self.state.lock().expect("queue lock");
        crate::download_drafts::remove(&mut state.db, ids)
    }

    pub(crate) fn switch_download_draft(
        &self,
        target: Option<i64>,
        current: Option<&str>,
    ) -> Result<crate::download_drafts::DraftSwitch, String> {
        let mut state = self.state.lock().expect("queue lock");
        crate::download_drafts::switch(&mut state.db, target, current)
    }

    pub(crate) fn snapshot_update(
        &self,
        known_revision: Option<u64>,
    ) -> (u64, Option<Snapshot>, Vec<TaskProgress>) {
        let runtime = self.state.lock().expect("queue lock");
        if known_revision != Some(runtime.revision) {
            let mut snapshot = Snapshot {
                tasks: runtime.snapshot.tasks.clone(),
                download_batches: runtime.snapshot.download_batches.clone(),
                subscriptions: Vec::new(),
                site_limits: runtime.snapshot.site_limits.clone(),
                settings: runtime.snapshot.settings.clone(),
                paused: runtime.snapshot.paused,
                prevent_idle_sleep: runtime.snapshot.prevent_idle_sleep,
                task_notifications: runtime.snapshot.task_notifications,
                sleep_request: runtime.sleep_request.status(),
            };
            for task in &mut snapshot.tasks {
                if task.status == Status::Downloading {
                    task.next_live_check_at = runtime.workers.get(&task.id).and_then(|worker| worker.next_live_check_at);
                }
            }
            let caps = &snapshot.settings.connection.site_download_limits;
            let has_downloads = !runtime.workers.is_empty();
            let checking_recovery = !snapshot.site_limits.is_empty()
                && (has_downloads || !runtime.active_probes.is_empty());
            if !snapshot.paused && ((!caps.is_empty() && has_downloads) || checking_recovery) {
                let active = runtime.active_download_sites();
                for task in &mut snapshot.tasks {
                    if !task.publish_pending
                        && !task.waiting_for_destination
                        && !runtime.moving_tasks.contains(&task.id)
                        && task.status == Status::Waiting
                        && !stopped_batch(task, &snapshot.download_batches)
                    {
                        if let Some(site) = site_limits::site_for_task(task) {
                            let downloads = active.get(&site).copied().unwrap_or_default();
                            task.waiting_for_site_download_limit =
                                caps.get(&site).copied().filter(|limit| downloads >= *limit);
                            task.waiting_for_site_recovery =
                                snapshot.site_limits.contains_key(&site)
                                    && (downloads > 0 || runtime.active_probes.contains_key(&site));
                        }
                    }
                }
            }
            return (runtime.revision, Some(snapshot), Vec::new());
        }
        let progress = runtime
            .snapshot
            .tasks
            .iter()
            .filter(|task| task.status.running() || task.automatic_transcription_progress.is_some())
            .map(|task| TaskProgress {
                id: task.id.clone(),
                status: task.status,
                progress: task.progress,
                speed: task.speed,
                eta: task.eta,
                download_step: task.download_step,
                recording_seconds: task.recording_seconds,
                next_live_check_at: runtime.workers.get(&task.id).and_then(|worker| worker.next_live_check_at),
                automatic_transcription_progress: task.automatic_transcription_progress.clone(),
            })
            .collect();
        (runtime.revision, None, progress)
    }

    pub fn settings(&self) -> Settings {
        self.state
            .lock()
            .expect("queue lock")
            .snapshot
            .settings
            .clone()
    }

    pub fn archive_info(&self) -> Result<ArchiveInfo, String> {
        let runtime = self.state.lock().expect("queue lock");
        archive::info(&runtime.db).map_err(archive_db_error)
    }

    pub fn set_archive_skipping(&self, enabled: bool) -> Result<ArchiveInfo, String> {
        let runtime = self.state.lock().expect("queue lock");
        archive::set_skipping(&runtime.db, enabled).map_err(archive_db_error)
    }

    pub fn import_archive(&self, path: &Path) -> Result<ImportReport, String> {
        let (entries, invalid) = archive::read_import(path)?;
        let mut runtime = self.state.lock().expect("queue lock");
        archive::import(&mut runtime.db, entries, invalid).map_err(archive_db_error)
    }

    pub fn archive_entries(&self) -> Result<Vec<String>, String> {
        let runtime = self.state.lock().expect("queue lock");
        archive::all_entries(&runtime.db).map_err(archive_db_error)
    }

    pub fn enqueue(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
    ) -> Result<EnqueueResult, String> {
        self.enqueue_items(items, options, None, None, false, BatchOptions::default())
    }

    pub fn enqueue_again(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
    ) -> Result<EnqueueResult, String> {
        self.enqueue_items(items, options, None, None, true, BatchOptions::default())
    }

    pub fn enqueue_to(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: &Path,
        allow_duplicate: bool,
    ) -> Result<EnqueueResult, String> {
        self.enqueue_items(
            items,
            options,
            Some(destination),
            None,
            allow_duplicate,
            BatchOptions::default(),
        )
    }

    pub fn enqueue_scheduled(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        at: u64,
        allow_duplicate: bool,
    ) -> Result<EnqueueResult, String> {
        self.enqueue_items(
            items,
            options,
            destination,
            Some(at),
            allow_duplicate,
            BatchOptions::default(),
        )
    }

    pub fn enqueue_merge(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        at: Option<u64>,
        request: BatchMergeRequest,
    ) -> Result<EnqueueResult, String> {
        self.enqueue_items(
            items,
            options,
            destination,
            at,
            false,
            BatchOptions {
                merge: Some(request),
                ..Default::default()
            },
        )
    }

    pub(crate) fn enqueue_items(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination_override: Option<&Path>,
        scheduled_at: Option<u64>,
        allow_duplicate: bool,
        batch: BatchOptions,
    ) -> Result<EnqueueResult, String> {
        batch.validate(&options)?;
        let submitted_as_batch = items.len() > 1;
        let stop_on_archive = batch.stop_on_archive && !allow_duplicate;
        validate_enqueue(&items, &options, destination_override, scheduled_at)?;
        let mut runtime = self.state.lock().expect("queue lock");
        let plan = plan_items(
            &runtime.snapshot,
            items,
            &options,
            destination_override,
            allow_duplicate,
        )?;
        let merge_plan = batch
            .merge
            .map(|request| {
                batch_merge::plan(
                    &plan,
                    &options,
                    destination_override,
                    &runtime.snapshot.settings,
                    request,
                )
            })
            .transpose()?;
        let mut merge_input_ids = Vec::new();
        let mut reserved = output_directories(&runtime.snapshot.tasks);
        let mut additions = Vec::new();
        let mut report = EnqueueResult::default();
        for PlannedItem {
            item,
            destination,
            duplicate_id,
            ..
        } in plan
        {
            let archive_boundary = duplicate_id.is_some()
                && stop_on_archive
                && archive::eligible_media(&options, &item)
                && archive::contains_item(&runtime.db, &item).map_err(archive_db_error)?;
            if let Some(id) = duplicate_id.filter(|_| !archive_boundary) {
                if merge_plan.is_some() {
                    merge_input_ids.push(id);
                    report.reused += 1;
                } else {
                    report.skipped.push(SkippedDownload {
                        item,
                        existing_task_id: id,
                    });
                }
                continue;
            }
            let mut task = new_task(item, options.clone(), destination, &mut reserved)?;
            task.require_existing_destination = destination_override.is_some();
            task.scheduled_at = scheduled_at;
            task.ignore_archive = allow_duplicate || merge_plan.is_some();
            if merge_plan.is_some() {
                merge_input_ids.push(task.id.clone());
            }
            additions.push(task);
        }
        report.added = additions.len();
        if let Some(plan) = merge_plan {
            if let Some(existing) = batch_merge::matching_task(
                &runtime.snapshot.tasks,
                &plan,
                &merge_input_ids,
                scheduled_at,
            ) {
                report.merge_id = Some(existing.id.clone());
                return Ok(report);
            }
            let source = additions
                .iter()
                .chain(&runtime.snapshot.tasks)
                .find(|task| task.id == merge_input_ids[0])
                .expect("merge input refers to a task");
            let mut task = batch_merge::new_merge_task(
                source.item.clone(),
                plan,
                merge_input_ids,
                &mut reserved,
            )?;
            task.require_existing_destination = destination_override.is_some();
            task.scheduled_at = scheduled_at;
            report.merge_id = Some(task.id.clone());
            additions.push(task);
        }
        if additions.is_empty() {
            return Ok(report);
        }
        if report.added == 1 && report.merge_id.is_none() {
            report.task_id = Some(additions[0].id.clone());
        }
        let mut next = runtime.snapshot.clone();
        let failure_limit = batch.failure_limit.filter(|_| additions.len() > 1);
        let success_limit = batch.success_limit.filter(|_| additions.len() > 1);
        let stop_on_filtered = batch.stop_on_filtered && additions.len() > 1;
        if submitted_as_batch
            || additions.len() > 1
            || stop_on_archive
            || stop_on_filtered
            || failure_limit.is_some()
            || success_limit.is_some()
        {
            report.batch_id = Some(attach_download_batch(
                &mut next,
                &mut additions,
                DownloadBatch {
                    failure_limit,
                    success_limit,
                    stop_on_archive,
                    stop_on_filtered,
                    ..DownloadBatch::default()
                },
                report.skipped.len(),
                report.reused,
            ));
        }
        next.tasks.extend(additions);
        runtime.commit(next)?;
        drop(runtime);
        self.kick();
        Ok(report)
    }

    pub fn preview_enqueue(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        scheduled_at: Option<u64>,
    ) -> Result<EnqueuePreview, String> {
        self.preview_items(
            items,
            options,
            destination,
            scheduled_at,
            BatchOptions::default(),
        )
    }

    pub fn preview_merge(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        scheduled_at: Option<u64>,
        request: BatchMergeRequest,
    ) -> Result<EnqueuePreview, String> {
        self.preview_items(
            items,
            options,
            destination,
            scheduled_at,
            BatchOptions {
                merge: Some(request),
                ..Default::default()
            },
        )
    }

    pub(crate) fn preview_items(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        scheduled_at: Option<u64>,
        batch: BatchOptions,
    ) -> Result<EnqueuePreview, String> {
        self.preview_plan(items, options, destination, scheduled_at, batch, false)
    }

    pub(crate) fn preview_copies(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        scheduled_at: Option<u64>,
    ) -> Result<EnqueuePreview, String> {
        self.preview_plan(
            items,
            options,
            destination,
            scheduled_at,
            BatchOptions::default(),
            true,
        )
    }

    fn preview_plan(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        destination: Option<&Path>,
        scheduled_at: Option<u64>,
        batch: BatchOptions,
        allow_duplicate: bool,
    ) -> Result<EnqueuePreview, String> {
        batch.validate(&options)?;
        validate_enqueue(&items, &options, None, scheduled_at)?;
        if destination.is_some_and(|path| !path.is_absolute()) {
            return Err("请选择使用绝对路径的保存文件夹".into());
        }
        let runtime = self.state.lock().expect("queue lock");
        let plan = plan_items(&runtime.snapshot, items, &options, destination, allow_duplicate)?;
        let mut batch_merge = batch
            .merge
            .map(|request| {
                batch_merge::plan(
                    &plan,
                    &options,
                    destination,
                    &runtime.snapshot.settings,
                    request,
                )
            })
            .transpose()?;
        let use_archive = !allow_duplicate && batch_merge.is_none()
            && (batch.stop_on_archive
                || archive::skipping_enabled(&runtime.db).map_err(archive_db_error)?);
        let checks_archive = use_archive
            && plan
                .iter()
                .any(|entry| archive::eligible_media(&options, &entry.item));
        let folder_style = options.advanced.task_folder_style;
        let mut reserved = folder_style.map(|_| output_directories(&runtime.snapshot.tasks));
        let rows = plan
            .into_iter()
            .map(|entry| {
                let eligible = archive::eligible_media(&options, &entry.item);
                let archived = use_archive
                    && eligible
                    && archive::contains_item(&runtime.db, &entry.item)
                        .map_err(archive_db_error)?;
                let duplicate =
                    entry.duplicate_id.is_some() && !(batch.stop_on_archive && archived);
                let folder_name = if duplicate {
                    None
                } else {
                    reserved
                        .as_mut()
                        .zip(folder_style)
                        .map(|(reserved, style)| {
                            reserved.name(
                                &entry.destination,
                                &entry.item.title,
                                entry.item.source_index.or(entry.item.playlist_index),
                                style,
                            )
                        })
                        .transpose()?
                };
                Ok(EnqueuePreviewRow {
                    key: entry.item.identity(),
                    media_tags: options
                        .advanced
                        .tag_by_collection
                        .then(|| options.advanced.resolved_media_tags(&entry.item))
                        .flatten(),
                    title: entry.item.title,
                    source: entry.item.source,
                    destination: entry.destination.to_string_lossy().into_owned(),
                    folder_name,
                    duplicate,
                    existing_task_id: entry.duplicate_id.filter(|_| duplicate),
                    existing_task_skipped_fragments: duplicate && entry.duplicate_skipped_fragments,
                    archived,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        if let Some((merge, reserved)) = batch_merge.as_mut().zip(reserved.as_mut()) {
            merge.preview_folder(reserved)?;
        }
        drop(runtime);
        let storage = output_folders::storage::inspect_all(
            rows.iter()
                .map(|row| Path::new(&row.destination))
                .chain(batch_merge.iter().map(|merge| merge.destination.as_path())),
            destination.is_some(),
        );
        Ok(EnqueuePreview {
            rows,
            storage,
            checks_archive,
            batch_merge,
        })
    }

    pub fn save_settings(&self, settings: Settings) -> Result<(), String> {
        settings.validate()?;
        {
            let mut runtime = self.state.lock().expect("queue lock");
            let mut next = runtime.snapshot.clone();
            next.settings = settings;
            runtime.commit(next)?;
        }
        self.kick();
        Ok(())
    }

    pub(crate) fn save_website_setting(
        &self,
        site: &str,
        setting: crate::connection::WebsiteSetting,
        retry_task_ids: Vec<String>,
    ) -> Result<SelectionResult, String> {
        let site = if crate::connection::canonical_site(site) {
            site.to_owned()
        } else {
            crate::connection::login_site(site).ok_or("无法识别此网站的域名。")?
        };
        let kind = setting.recovery_kind();
        let selected: HashSet<_> = retry_task_ids.into_iter().collect();
        let mut applied = 0;
        {
            let mut runtime = self.state.lock().expect("queue lock");
            let mut next = runtime.snapshot.clone();
            setting.apply(&mut next.settings.connection, site.clone());
            next.settings.connection.validate()?;
            if !selected.is_empty() {
                for task in &mut next.tasks {
                    if selected.contains(&task.id)
                        && matches_website_recovery(&runtime, task, &site, kind)
                        && recovered_output(task).is_none()
                    {
                        requeue_task(task);
                        applied += 1;
                    }
                }
            }
            runtime.commit(next)?;
        }
        self.kick();
        Ok(SelectionResult {
            applied,
            skipped: selected.len() - applied,
        })
    }

    pub(crate) fn website_retry_tasks(&self, id: &str, kind: WebsiteRecovery) -> Vec<WebsiteRetryTask> {
        let runtime = self.state.lock().expect("queue lock");
        let tasks = &runtime.snapshot.tasks;
        let Some(anchor) = tasks.iter().find(|task| task.id == id) else {
            return Vec::new();
        };
        let Some(site) = site_limits::site_for_task(anchor)
            .filter(|site| matches_website_recovery(&runtime, anchor, site, kind))
        else {
            return Vec::new();
        };
        tasks
            .iter()
            .filter(|task| task.id != id && matches_website_recovery(&runtime, task, &site, kind))
            .map(|task| WebsiteRetryTask {
                id: task.id.clone(),
                title: task.item.title.clone(),
            })
            .collect()
    }

    pub(crate) fn set_transcription_settings(
        &self,
        settings: crate::transcription::TranscriptionSettings,
    ) -> Result<(), String> {
        settings.validate()?;
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        next.settings.transcription = settings;
        runtime.commit(next)
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        next.paused = paused;
        let mut cancelled = Vec::new();
        if paused {
            for task in &mut next.tasks {
                if (task.status == Status::Downloading && task.recording_seconds.is_none())
                    || (task.status == Status::Processing && task.batch_merge.is_some())
                {
                    task.status = Status::Waiting;
                    task.speed = None;
                    task.eta = None;
                    cancelled.push(task.id.clone());
                }
            }
        }
        runtime.commit(next)?;
        for id in cancelled {
            if let Some(worker) = runtime.workers.get(&id) {
                worker.cancel.send_replace(true);
            }
        }
        drop(runtime);
        self.kick();
        Ok(())
    }

    pub fn set_prevent_idle_sleep(&self, enabled: bool) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.snapshot.prevent_idle_sleep != enabled {
            let mut next = runtime.snapshot.clone();
            next.prevent_idle_sleep = enabled;
            runtime.commit(next)?;
            runtime.update_sleep_request(now_seconds());
        }
        Ok(())
    }

    pub(crate) fn set_task_notifications(&self, enabled: bool) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.snapshot.task_notifications != enabled {
            let mut next = runtime.snapshot.clone();
            next.task_notifications = enabled;
            runtime.commit(next)?;
        }
        Ok(())
    }

    pub(crate) fn task_notification_signal(&self) -> Arc<Notify> {
        let runtime = self.state.lock().expect("queue lock");
        runtime.task_notification_signal.clone()
    }

    pub(crate) fn take_task_notifications(&self) -> NotificationSummary {
        let mut runtime = self.state.lock().expect("queue lock");
        let summary = std::mem::take(&mut runtime.task_notifications);
        if runtime.stopping {
            return NotificationSummary::default();
        }
        summary
    }

    pub(crate) fn report_task_outcome(&self, work: Work, finished: bool) {
        let mut summary = NotificationSummary::default();
        summary.record(work, finished);
        let mut runtime = self.state.lock().expect("queue lock");
        runtime.record_task_notifications(summary);
    }

    pub fn action(&self, id: &str, action: &str) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.moving_tasks.contains(id) {
            return Err("正在更换这个任务的保存位置。".into());
        }
        let mut next = runtime.snapshot.clone();
        let index = next
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or("找不到该任务")?;
        let task = &mut next.tasks[index];
        let batch_stopped = stopped_batch(task, &next.download_batches);
        let ordered = task
            .batch_id
            .as_ref()
            .and_then(|id| next.download_batches.get(id))
            .is_some_and(DownloadBatch::keeps_order);
        let now = now_seconds();
        let mut remove_staging = None;
        let mut published = false;
        match (action, task.status) {
            ("pause", _) if task.status == Status::Waiting || can_pause_running_task(task) => {
                pause_task(task);
            }
            ("finish_recording", Status::Downloading)
                if task.recording_seconds.is_some() && runtime.workers.contains_key(id) =>
            {
                task.status = Status::Processing;
            }
            ("resume", Status::Paused) | ("retry", Status::Failed) => {
                requeue_task(task);
            }
            ("retry_site_once", Status::Failed)
                if !runtime.workers.contains_key(id) && can_retry_site_limit(task) =>
            {
                requeue_site_retry(task);
            }
            ("restart_from_start", Status::Paused | Status::Failed) => {
                remove_staging = requeue_from_start(task, runtime.workers.contains_key(id))?;
            }
            ("retry_archived", Status::Archived) => {
                task.status = Status::Waiting;
                task.ignore_archive = true;
            }
            ("retry_limited", Status::Limited) => {
                task.ignore_size_limits = true;
                if task
                    .size_result
                    .is_some_and(|result| result.scope == crate::size_limits::SizeScope::Output)
                    && select_output(task, &staging_dir(task)).is_ok()
                {
                    if let Some((id, batch)) = task
                        .batch_id
                        .as_ref()
                        .and_then(|id| next.download_batches.get(id).map(|batch| (id, batch)))
                        .filter(|(_, batch)| batch.success_limit.is_some())
                    {
                        if batch.stopped() {
                            return Err("本批已暂停。继续批次后即可保存暂存成品。".into());
                        }
                        let active = runtime
                            .snapshot
                            .tasks
                            .iter()
                            .filter(|task| {
                                task.batch_id.as_ref() == Some(id)
                                    && runtime.workers.contains_key(&task.id)
                            })
                            .count() as u32;
                        if active >= batch.remaining_successes() {
                            return Err(
                                "本批的剩余名额已分配给运行中的任务，请等待任务结束后再保存。"
                                    .into(),
                            );
                        }
                    }
                    let output = publish_in_queue(&mut runtime, &mut next, index)?;
                    mark_completed(&mut next.tasks[index], output, &mut next.download_batches);
                    published = true;
                } else {
                    task.status = Status::Waiting;
                    task.size_result = None;
                }
            }
            ("prioritize", Status::Waiting)
                if !batch_stopped && !ordered && ready_to_start(task, &next.site_limits, now) => {}
            ("start_now", Status::Waiting) if !batch_stopped && task.scheduled_at.is_some() => {
                task.scheduled_at = None;
            }
            ("retry_network_now", Status::Waiting)
                if !batch_stopped
                    && !task.waiting_for_destination
                    && task.scheduled_at.is_none_or(|at| at <= now)
                    && site_limits::deadline(&next.site_limits, task)
                        .is_none_or(|at| at <= now) =>
            {
                let retry = task
                    .network_retry
                    .as_mut()
                    .filter(|retry| retry.at > now)
                    .ok_or("任务已准备重试，请刷新队列。")?;
                retry.at = now;
            }
            (
                "remove",
                Status::Waiting
                | Status::Paused
                | Status::Failed
                | Status::Archived
                | Status::Filtered
                | Status::Limited,
            ) => {
                if !runtime.workers.contains_key(id) {
                    remove_staging = Some(staging_dir(task));
                }
                let removed = next.tasks.remove(index);
                if let Some(batch) = removed.batch_id {
                    if !next
                        .tasks
                        .iter()
                        .any(|task| task.batch_id.as_deref() == Some(batch.as_str()))
                    {
                        next.download_batches.remove(&batch);
                    }
                }
            }
            _ => return Err("当前任务状态不支持这个操作".into()),
        }
        if !ordered && matches!(action, "prioritize" | "start_now") {
            if let Some(first) = next.tasks[..index]
                .iter()
                .position(|task| task.status == Status::Waiting)
            {
                let task = next.tasks.remove(index);
                next.tasks.insert(first, task);
            }
        }
        if matches!(action, "remove" | "restart_from_start") || published {
            runtime.commit_archive(next, &[(id, published)])?;
        } else {
            runtime.commit(next)?;
        }
        if let Some(worker) = runtime.workers.get(id) {
            match action {
                "pause" | "remove" => {
                    worker.cancel.send_replace(true);
                }
                "finish_recording" => {
                    worker.finish_recording.send_replace(true);
                }
                _ => {}
            }
        }
        drop(runtime);
        if let Some(directory) = remove_staging {
            if action == "restart_from_start" {
                discard_retry_staging(directory);
            } else {
                let _ = fs::remove_dir_all(directory);
            }
        }
        self.kick();
        Ok(())
    }

    pub(crate) fn apply_selection(
        &self,
        ids: &[String],
        action: SelectionAction,
    ) -> Result<SelectionResult, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if let SelectionAction::Schedule { scheduled_at } = action {
            validate_schedule_time(scheduled_at)?;
        }
        let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
        if matches!(action, SelectionAction::Prioritize) {
            let applied = runtime.prioritize_selection(&selected)?;
            drop(runtime);
            if applied > 0 {
                self.kick();
            }
            return Ok(SelectionResult {
                applied,
                skipped: selected.len() - applied,
            });
        }
        let mut next = runtime.snapshot.clone();
        let mut applied = 0;
        let mut cancelling = Vec::new();
        let mut restarting = Vec::new();
        for task in next.tasks.iter_mut().filter(|task| {
            selected.contains(task.id.as_str()) && !runtime.moving_tasks.contains(&task.id)
        }) {
            match (action, task.status) {
                (SelectionAction::Pause, _)
                    if task.status == Status::Waiting
                        || (can_pause_running_task(task)
                            && (task.batch_merge.is_some()
                                || !crate::live_recording::can_record(
                                    &task.options,
                                    &task.item,
                                ))) =>
                {
                    pause_task(task);
                    cancelling.push(task.id.clone());
                }
                (SelectionAction::Resume, Status::Paused)
                | (SelectionAction::Retry, Status::Failed) => {
                    requeue_task(task);
                }
                (SelectionAction::RetryNetwork, _) if can_retry_transient_network(task) => {
                    requeue_task(task);
                }
                (SelectionAction::RetrySiteOnce, _)
                    if !runtime.workers.contains_key(&task.id) && can_retry_site_limit(task) =>
                {
                    requeue_site_retry(task);
                }
                (SelectionAction::RestartFromStart, Status::Paused | Status::Failed) => {
                    let Ok(staging) =
                        requeue_from_start(task, runtime.workers.contains_key(&task.id))
                    else {
                        continue;
                    };
                    restarting.push((task.id.clone(), staging));
                }
                (SelectionAction::Schedule { scheduled_at }, Status::Waiting) => {
                    task.scheduled_at = Some(scheduled_at);
                }
                (SelectionAction::ClearSchedule, Status::Waiting)
                    if task.scheduled_at.is_some() =>
                {
                    task.scheduled_at = None;
                }
                _ => continue,
            }
            applied += 1;
        }
        if applied > 0 {
            let finalized: Vec<_> = restarting
                .iter()
                .map(|(id, _)| (id.as_str(), false))
                .collect();
            runtime.commit_archive(next, &finalized)?;
            for id in cancelling {
                if let Some(worker) = runtime.workers.get(&id) {
                    worker.cancel.send_replace(true);
                }
            }
            drop(runtime);
            for (_, staging) in restarting {
                if let Some(directory) = staging {
                    discard_retry_staging(directory);
                }
            }
            self.kick();
        }
        Ok(SelectionResult {
            applied,
            skipped: selected.len() - applied,
        })
    }

    pub fn retry_failed(&self, subscription_id: Option<&str>) -> Result<usize, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let mut count = 0;
        for task in &mut next.tasks {
            if task.status == Status::Failed
                && !runtime.moving_tasks.contains(&task.id)
                && subscription_id.is_none_or(|id| task.belongs_to_subscription(id))
            {
                requeue_task(task);
                count += 1;
            }
        }
        if count > 0 {
            runtime.commit(next)?;
        }
        drop(runtime);
        self.kick();
        Ok(count)
    }

    pub(crate) fn resume_download_batch(&self, id: &str) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let batch = next
            .download_batches
            .get_mut(id)
            .ok_or("找不到这个下载批次")?;
        if !batch.stopped() {
            return Ok(());
        }
        batch.failures = 0;
        batch.completed = 0;
        batch.archive_boundary = None;
        batch.filter_boundary = None;
        runtime.commit(next)?;
        drop(runtime);
        self.kick();
        Ok(())
    }

    pub fn retry_with_options(
        &self,
        id: &str,
        metadata: MediaItem,
        options: DownloadOptions,
        destination: Option<&Path>,
        use_default_destination: bool,
        scheduled_at: Option<u64>,
    ) -> Result<String, String> {
        self.retry_edited_task(
            id,
            RetryMedia::Refreshed(metadata),
            options,
            destination,
            use_default_destination,
            scheduled_at,
        )
    }

    pub(crate) fn replace_failed_source(
        &self,
        id: &str,
        metadata: MediaItem,
        options: DownloadOptions,
        destination: Option<&Path>,
        use_default_destination: bool,
        scheduled_at: Option<u64>,
    ) -> Result<String, String> {
        self.retry_edited_task(
            id,
            RetryMedia::Replacement(metadata),
            options,
            destination,
            use_default_destination,
            scheduled_at,
        )
    }

    fn retry_edited_task(
        &self,
        id: &str,
        media: RetryMedia,
        options: DownloadOptions,
        destination: Option<&Path>,
        use_default_destination: bool,
        scheduled_at: Option<u64>,
    ) -> Result<String, String> {
        if scheduled_at.is_some_and(|at| at <= now_seconds()) {
            return Err("请选择晚于当前时间的计划开始时间。".into());
        }
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.moving_tasks.contains(id) {
            return Err("正在更换这个任务的保存位置。".into());
        }
        let index = runtime
            .snapshot
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or("原任务已从队列移除或重新排队，请刷新后查看")?;
        let original = &runtime.snapshot.tasks[index];
        validate_retry_target(original, runtime.workers.contains_key(id))?;
        let (item, replacing_source) = match media {
            RetryMedia::Replacement(mut item) => {
                let url = web_url(&item.url).ok_or("请输入有效的新链接")?;
                if item.playlist_index.is_some() || item.is_flat {
                    return Err("请选择可直接解析的单条媒体链接".into());
                }
                item.url = url.to_string();
                item.source_index = original.item.source_index.or(original.item.playlist_index);
                item.playlist_title = original.item.playlist_title.clone().or(item.playlist_title);
                (item, true)
            }
            RetryMedia::Refreshed(metadata) => {
                (refreshed_retry_media(&original.item, metadata)?, false)
            }
        };
        let destination = destination
            .or_else(|| (!use_default_destination).then_some(Path::new(&original.destination)));
        let existing = index_task_outputs(&runtime.snapshot.tasks);
        let planned = plan_retry(
            &runtime.snapshot,
            &existing,
            original,
            item,
            &options,
            destination,
            scheduled_at,
        )?;
        let mut reserved = output_directories(&runtime.snapshot.tasks);
        let mut task = new_retry_task(
            original,
            planned,
            options,
            destination.is_some(),
            scheduled_at,
            &mut reserved,
        )?;
        if replacing_source {
            task.ignore_archive = false;
        }
        let replacement = task.id.clone();
        let old_staging = retry_staging_directory(original);
        let mut next = runtime.snapshot.clone();
        next.tasks[index] = task;
        commit_retry_replacements(
            &mut runtime,
            next,
            &HashMap::from([(id.to_owned(), replacement.clone())]),
        )?;
        drop(runtime);
        old_staging.into_iter().for_each(discard_retry_staging);
        self.kick();
        Ok(replacement)
    }

    pub fn reschedule(&self, id: &str, at: u64) -> Result<(), String> {
        validate_schedule_time(at)?;
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let task = next
            .tasks
            .iter_mut()
            .find(|task| task.id == id)
            .ok_or("找不到该任务")?;
        if task.status != Status::Waiting || task.scheduled_at.is_none() {
            return Err("只能修改仍在等待的定时任务".into());
        }
        task.scheduled_at = Some(at);
        runtime.commit(next)?;
        drop(runtime);
        self.kick();
        Ok(())
    }

    pub fn output_path(&self, id: &str) -> Result<PathBuf, String> {
        let runtime = self.state.lock().expect("queue lock");
        let task = runtime
            .snapshot
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or("找不到该任务")?;
        if task.relocated_directory.is_some() {
            return crate::output_inventory::relinked_path(task);
        }
        if task.folder_name.is_some() && !output_folders::owns(task, &published_dir(task)) {
            return Err("成品文件夹已移动或被替换".into());
        }
        task.output_path
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| path.exists())
            .ok_or_else(|| "成品已移动、删除或尚未生成".into())
    }

    pub(crate) fn revealable_output_path(&self, id: &str) -> Result<Option<PathBuf>, String> {
        let task = self.finished_task(id)?;
        Ok(self
            .output_path(id)
            .ok()
            .filter(|path| !path.is_dir() || !crate::output_inventory::needs_relink(&task)))
    }

    pub fn finished_task(&self, id: &str) -> Result<Task, String> {
        self.state
            .lock()
            .expect("queue lock")
            .snapshot
            .tasks
            .iter()
            .find(|task| task.id == id && task.status == Status::Done)
            .cloned()
            .ok_or_else(|| "找不到这个已完成的任务".into())
    }

    pub(crate) fn download_batch_title(&self, id: &str) -> Option<String> {
        self.state
            .lock()
            .expect("queue lock")
            .snapshot
            .download_batches
            .get(id)
            .map(|batch| batch.title.clone())
    }

    pub(crate) fn record_transcription_files(
        &self,
        id: &str,
        source: crate::model::TranscriptionSource,
        original_path: &Path,
        files: &[&Path],
        automatic: bool,
        manual_job: Option<Uuid>,
    ) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let task = next
            .tasks
            .iter_mut()
            .find(|task| task.id == id && task.status == Status::Done)
            .ok_or("原下载任务已移除。")?;
        let names =
            crate::output_inventory::transcription_names(task, &source.name, original_path, files)?;
        if let Some(stamp) = source.stamp {
            use crate::automatic_transcription::{Checkpoint, SourceStamp, State};
            let current_stamp = fs::symlink_metadata(original_path)
                .ok()
                .and_then(|info| SourceStamp::from_metadata(&info));
            if Some(stamp) != current_stamp {
                return Err("原文件在转写期间已变更，请重新转写。".into());
            }
            if automatic {
                if !matches!(task.automatic_transcription, Some(State::Running)) {
                    return Err("自动转写任务状态已变更。".into());
                }
                task.automatic_transcription_checkpoints.insert(
                    source.name.clone(),
                    Checkpoint {
                        stamp,
                        files: names.clone(),
                    },
                );
            }
        }
        for name in names {
            task.transcription_sources.insert(name.clone(), source.clone());
            if !task.transcription_files.contains(&name) {
                task.transcription_files.push(name);
            }
        }
        runtime.commit_with(next, |transaction| {
            if let Some(job_id) = manual_job {
                manual_transcription::checkpoint(
                    transaction,
                    job_id,
                    &crate::batch_media::Source::History {
                        task_id: id.to_owned(),
                        name: source.name,
                    },
                    files,
                )?;
            }
            Ok(())
        })
    }

    pub(crate) fn save_subtitle_translation(
        &self,
        id: &str,
        source: &str,
        original_path: &Path,
        stamp: crate::automatic_transcription::SourceStamp,
        translation: &str,
        bilingual: bool,
        embedded_track: Option<usize>,
        manual_job: Option<Uuid>,
    ) -> Result<PathBuf, String> {
        use crate::{automatic_transcription::SourceStamp, output_inventory};
        use std::io::{ErrorKind, Write};

        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let task = next
            .tasks
            .iter_mut()
            .find(|task| task.id == id && task.status == Status::Done)
            .ok_or("原下载任务已移除。")?;
        let (current, kind) = output_inventory::review_file(task, source)?;
        let current_stamp = fs::symlink_metadata(&current)
            .ok()
            .filter(|info| info.is_file())
            .and_then(|info| SourceStamp::from_metadata(&info));
        let expected = if embedded_track.is_some() {
            output_inventory::ReviewKind::Media
        } else {
            output_inventory::ReviewKind::Subtitle
        };
        if kind != expected
            || current != original_path
            || current_stamp != Some(stamp)
        {
            return Err("原字幕在翻译期间已移动或变更，请刷新清单后重试。".into());
        }
        let parent = current.parent().ok_or("无法访问原字幕文件夹。")?;
        let stem = current
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("原字幕文件名无效。")?;
        let stem = crate::engine::safe_component(stem);
        let stem = match embedded_track {
            Some(index) => format!("{stem} - 字幕{:02}", index.saturating_add(1)),
            None => stem,
        };
        let label = if bilingual { "双语字幕" } else { "简体中文" };
        let save_error = "无法在原字幕所在文件夹保存译文。";
        let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|_| save_error)?;
        staged
            .write_all(translation.as_bytes())
            .and_then(|_| staged.as_file().sync_all())
            .map_err(|_| save_error)?;
        for attempt in 1..=1000 {
            let name = if attempt == 1 {
                format!("{stem} - {label}.srt")
            } else {
                format!("{stem} - {label} ({attempt}).srt")
            };
            let path = parent.join(&name);
            match staged.persist_noclobber(&path) {
                Ok(_) => {
                    let relative = source
                        .rsplit_once('/')
                        .map_or_else(|| name.clone(), |(folder, _)| format!("{folder}/{name}"));
                    if bilingual {
                        task.bilingual_subtitle_translations.insert(relative.clone());
                    }
                    if let Some(index) = embedded_track {
                        task.subtitle_translation_tracks.insert(relative.clone(), index);
                    }
                    task.subtitle_translations
                        .insert(relative, source.to_owned());
                    let committed = runtime.commit_with(next, |transaction| {
                        if let Some(job_id) = manual_job {
                            manual_transcription::checkpoint(
                                transaction,
                                job_id,
                                &crate::batch_media::Source::History {
                                    task_id: id.to_owned(),
                                    name: source.to_owned(),
                                },
                                &[&path],
                            )?;
                        }
                        Ok(())
                    });
                    if let Err(error) = committed {
                        let _ = fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(path);
                }
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => staged = error.file,
                Err(_) => return Err(save_error.into()),
            }
        }
        Err("同名译文过多，请整理原字幕文件夹后重试。".into())
    }

    pub(crate) fn apply_relinked_outputs(
        &self,
        changes: Vec<crate::history_relink::Change>,
    ) -> Result<usize, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let mut by_id: HashMap<_, _> = changes
            .into_iter()
            .map(|change| (change.id.clone(), change))
            .collect();
        let mut updated = 0;
        for task in &mut next.tasks {
            let Some(change) = by_id.remove(&task.id) else {
                continue;
            };
            if task.status == Status::Done && task.output_path.as_deref() == Some(&change.old_path)
            {
                task.output_path = Some(change.new_path);
                task.relocated_directory = change.directory;
                updated += 1;
            }
        }
        if updated > 0 {
            runtime.commit(next)?;
        }
        Ok(updated)
    }

    pub fn task_diagnostics(&self, id: &str) -> Result<DiagnosticReport, String> {
        let runtime = self.state.lock().expect("queue lock");
        let task = runtime
            .snapshot
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or("找不到该任务")?;
        if task.status != Status::Failed {
            return Err("该任务当前没有失败记录".into());
        }
        let trace = retry_trace(task);
        let mut report = trace.report();
        if task.batch_merge.is_none() {
            report.retry_edit = trace.retry_edit(&task.options);
        }
        Ok(report)
    }

    pub fn kick(&self) {
        let work = {
            let mut runtime = self.state.lock().expect("queue lock");
            let now = now_seconds();
            if runtime.snapshot.paused || runtime.stopping {
                self.refresh_scheduled_wake(&mut runtime, now);
                return;
            }
            let capacity = runtime
                .snapshot
                .settings
                .concurrency
                .saturating_sub(runtime.workers.len());
            if capacity > 0 {
                self.check_waiting_destinations(&mut runtime, now);
            }
            let mut next = runtime.snapshot.clone();
            let statuses: HashMap<_, _> = runtime
                .snapshot
                .tasks
                .iter()
                .map(|task| (task.id.as_str(), task.status))
                .collect();
            let mut active_sites = runtime.active_download_sites();
            let caps = &runtime.snapshot.settings.connection.site_download_limits;
            let mut active_in_batch = HashMap::<String, u32>::new();
            for task in &runtime.snapshot.tasks {
                if let Some(id) = task
                    .batch_id
                    .as_ref()
                    .filter(|_| runtime.workers.contains_key(&task.id))
                {
                    *active_in_batch.entry(id.clone()).or_default() += 1;
                }
            }
            let limits = &next.site_limits;
            let batches = &next.download_batches;
            let first = ordered_batch_heads(&runtime.snapshot);
            let claimed: Vec<_> = next
                .tasks
                .iter_mut()
                .filter_map(|task| {
                    if !ready_to_start(task, limits, now)
                        || runtime.workers.contains_key(&task.id)
                        || runtime.moving_tasks.contains(&task.id)
                        || !merge_ready(task, &statuses)
                        || !next_in_batch_order(task, &first)
                        || DestinationCheck::for_task(task).is_some_and(|target| {
                            !matches!(
                                runtime.destination_checks.get(&target),
                                Some(DestinationState::Available)
                            )
                        })
                    {
                        return None;
                    }
                    let guarded = task
                        .batch_id
                        .as_ref()
                        .and_then(|id| batches.get(id).map(|batch| (id, batch)));
                    if guarded.is_some_and(|(id, batch)| {
                        // Each in-flight task may consume a success or failure slot.
                        active_in_batch.get(id).copied().unwrap_or(0) >= batch.slots()
                    }) {
                        return None;
                    }
                    let site = (!task.publish_pending)
                        .then(|| site_limits::site_for_task(task))
                        .flatten();
                    let recovery_deadline = site
                        .as_ref()
                        .and_then(|site| limits.get(site))
                        .map(|limit| limit.until);
                    if let Some(site) = site.as_ref() {
                        let used = active_sites.entry(site.clone()).or_default();
                        if (recovery_deadline.is_some()
                            && (*used > 0 || runtime.active_probes.contains_key(site)))
                            || caps.get(site).is_some_and(|limit| *used >= *limit)
                        {
                            return None;
                        }
                        *used += 1;
                    }
                    if let Some((id, _)) = guarded {
                        *active_in_batch.entry(id.clone()).or_default() += 1;
                    }
                    let force_archive = guarded.is_some_and(|(_, batch)| batch.stop_on_archive)
                        && !task.publish_pending
                        && !task.ignore_archive
                        && archive::eligible(task);
                    Some((task, site, recovery_deadline, force_archive))
                })
                .take(capacity)
                .map(|(task, site, recovery_deadline, force_archive)| {
                    task.status = if task.batch_merge.is_some() {
                        Status::Processing
                    } else {
                        Status::Downloading
                    };
                    task.error = None;
                    task.diagnostics = None;
                    task.recording_seconds = None;
                    task.waiting_for_destination = false;
                    (task.clone(), site, recovery_deadline, force_archive)
                })
                .collect();
            if claimed.is_empty() {
                self.refresh_scheduled_wake(&mut runtime, now);
                return;
            }
            let archive = || -> rusqlite::Result<_> {
                if !claimed
                    .iter()
                    .any(|(task, _, _, _)| !task.ignore_archive && archive::eligible(task))
                {
                    return Ok((false, None));
                }
                let enabled = archive::skipping_enabled(&runtime.db)?;
                let text = if enabled || claimed.iter().any(|(_, _, _, force)| *force) {
                    archive::stored_text(&runtime.db)?
                } else {
                    None
                };
                Ok((enabled, text))
            };
            let (archive_enabled, archive_text) = match archive() {
                Ok(found) => found,
                Err(error) => {
                    eprintln!("{}", archive_db_error(error));
                    runtime.update_sleep_request(now);
                    return;
                }
            };
            if let Err(error) = runtime.commit(next) {
                eprintln!("{error}");
                runtime.update_sleep_request(now);
                return;
            }
            let settings = runtime.snapshot.settings.clone();
            let work = claimed
                .into_iter()
                .map(|(task, site, recovery_deadline, force_archive)| {
                    let (cancel, cancel_receiver) = watch::channel(false);
                    let (finish_recording, finish_receiver) = watch::channel(false);
                    runtime.workers.insert(
                        task.id.clone(),
                        Worker {
                            cancel,
                            finish_recording,
                            trace: TraceBuilder::default(),
                            site,
                            recovery_deadline,
                            network_failure: None,
                            next_live_check_at: None,
                        },
                    );
                    let archive_text = if !task.ignore_archive && (force_archive || archive_enabled)
                    {
                        archive_text.clone()
                    } else {
                        None
                    };
                    (
                        task,
                        settings.clone(),
                        cancel_receiver,
                        finish_receiver,
                        archive_text,
                        force_archive,
                    )
                })
                .collect::<Vec<_>>();
            self.refresh_scheduled_wake(&mut runtime, now);
            work
        };
        for (task, settings, cancelled, finish_recording, archive_text, force_archive) in work {
            let queue = self.clone();
            tauri::async_runtime::spawn(async move {
                let destination = DestinationCheck::for_task(&task);
                let known = if force_archive {
                    let runtime = queue.state.lock().expect("queue lock");
                    archive::contains_item(&runtime.db, &task.item).map_err(archive_db_error)
                } else {
                    Ok(false)
                };
                let result = if !matches!(known, Ok(false)) {
                    known.map(|_| DownloadOutcome::Archived)
                } else if task.publish_pending {
                    Ok(DownloadOutcome::Staged)
                } else if let Some(merge) = &task.batch_merge {
                    queue.run_batch_merge(&task, merge, cancelled).await
                } else {
                    queue
                        .tools
                        .refreshed()
                        .download(
                            &task,
                            &settings,
                            cancelled,
                            finish_recording,
                            archive_text.as_deref(),
                            |update| queue.progress(&task.id, update),
                        )
                        .await
                };
                let offline = match (destination, &result) {
                    (Some(target), Err(error)) if probe_http_status(error) != Some(429) => {
                        error.contains(DESTINATION_UNAVAILABLE)
                            || error == crate::subscriptions::destination::UNAVAILABLE
                            || destination_is_offline(target).await
                    }
                    (Some(target), Ok(DownloadOutcome::Published(_) | DownloadOutcome::Staged)) => {
                        destination_is_offline(target).await
                    }
                    _ => false,
                };
                queue.finish(&task, result, offline);
            });
        }
    }

    fn refresh_scheduled_wake(&self, runtime: &mut Runtime, now: u64) {
        runtime.update_sleep_request(now);
        let due = if runtime.stopping
            || runtime.snapshot.paused
            || runtime.workers.len() >= runtime.snapshot.settings.concurrency
        {
            None
        } else {
            let first = ordered_batch_heads(&runtime.snapshot);
            runtime
                .snapshot
                .tasks
                .iter()
                .filter(|task| task.status == Status::Waiting)
                .filter(|task| !stopped_batch(task, &runtime.snapshot.download_batches))
                .filter(|task| next_in_batch_order(task, &first))
                .filter_map(|task| ready_at(task, &runtime.snapshot.site_limits))
                .filter(|scheduled| *scheduled > now)
                .chain(
                    runtime
                        .destination_checks
                        .values()
                        .filter_map(|state| match state {
                            DestinationState::Unavailable(at) if *at > now => Some(*at),
                            _ => None,
                        }),
                )
                .min()
        };
        if due == runtime.scheduled_wake.as_ref().map(|(at, _)| *at) {
            return;
        }
        if let Some((_, wake)) = runtime.scheduled_wake.take() {
            wake.abort();
        }
        if let Some(at) = due {
            let queue = Arc::downgrade(&self.state);
            let tools = self.tools.clone();
            let wake = tauri::async_runtime::spawn(async move {
                // Recheck wall time periodically to handle system clock adjustments.
                tokio::time::sleep(Duration::from_secs((at - now).min(60))).await;
                if let Some(state) = queue.upgrade() {
                    let queue = Queue { state, tools };
                    {
                        let mut runtime = queue.state.lock().expect("queue lock");
                        if runtime
                            .scheduled_wake
                            .as_ref()
                            .is_none_or(|(scheduled, _)| *scheduled != at)
                        {
                            return;
                        }
                        runtime.scheduled_wake.take();
                    }
                    queue.kick();
                }
            });
            runtime.scheduled_wake = Some((at, wake));
        }
    }

    fn progress(&self, id: &str, update: Update) {
        let mut runtime = self.state.lock().expect("queue lock");
        let Runtime {
            snapshot, workers, ..
        } = &mut *runtime;
        let Some(worker) = workers.get_mut(id) else {
            return;
        };
        let Some(task) = snapshot
            .tasks
            .iter_mut()
            .find(|task| task.id == id && task.status.running())
        else {
            return;
        };
        let mut persist = false;
        match update {
            Update::Started => worker.trace.enter(DiagnosticStage::InvokingTool),
            Update::Diagnostic(event) => worker.trace.record(event),
            Update::SourceFragmentsSkipped(skipped) => {
                persist = task.skipped_fragments != skipped;
                task.skipped_fragments = skipped;
            }
            Update::NetworkFailure(reason) => {
                if task.status == Status::Downloading {
                    worker.network_failure = Some(reason);
                }
            }
            Update::LiveCheckAt(at) if task.status == Status::Downloading && task.recording_seconds.is_none() => {
                worker.next_live_check_at = at;
            }
            Update::LiveCheckAt(_) => {}
            Update::Transfer {
                progress,
                speed,
                eta,
                step,
            } => {
                if task.recording_seconds.is_some() {
                    return;
                }
                worker.next_live_check_at = None;
                worker.trace.enter(DiagnosticStage::Downloading);
                task.status = Status::Downloading;
                task.progress = progress.map(|progress| progress.min(99.0));
                task.speed = speed;
                task.eta = eta;
                task.download_step = step;
            }
            event @ (Update::Processing | Update::MergingTracks) => {
                worker.next_live_check_at = None;
                worker.trace.enter(DiagnosticStage::Processing);
                task.status = Status::Processing;
                task.speed = None;
                task.eta = None;
                task.download_step = matches!(event, Update::MergingTracks).then_some(DownloadStep {
                    kind: DownloadStepKind::Merging,
                    track: None,
                });
            }
            Update::Recording(seconds) => {
                worker.next_live_check_at = None;
                if task.recording_seconds.is_none() {
                    worker.trace.enter(DiagnosticStage::Downloading);
                    task.status = Status::Downloading;
                }
                task.recording_seconds = Some(seconds);
                task.progress = None;
                task.speed = None;
                task.eta = None;
                task.download_step = None;
            }
        }
        if persist {
            let next = runtime.snapshot.clone();
            if let Err(error) = runtime.commit(next) {
                eprintln!("{error}");
            }
        }
    }

    fn finish(&self, task: &Task, mut result: Result<DownloadOutcome, String>, offline: bool) {
        let mut runtime = self.state.lock().expect("queue lock");
        let worker = runtime.workers.remove(&task.id);
        let network_failure = worker.as_ref().and_then(|worker| worker.network_failure);
        let recovered_site = worker.as_ref().and_then(|worker| {
            worker
                .site
                .as_ref()
                .zip(worker.recovery_deadline)
                .map(|(site, deadline)| (site.clone(), deadline))
        });
        let mut trace = worker.map(|worker| worker.trace).unwrap_or_default();
        let mut next = runtime.snapshot.clone();
        if let Some(index) = next.tasks.iter().position(|item| item.id == task.id) {
            let current = &next.tasks[index];
            // A worker can finish its download before observing the shutdown signal.
            if current.status.running()
                && (!runtime.stopping || current.recording_seconds.is_some() || result.is_ok())
            {
                if let Some(artifacts) = result.as_ref().ok().and_then(DownloadOutcome::artifacts) {
                    if current.media_files != artifacts.media_files
                        || current.subtitle_files != artifacts.subtitle_files
                        || current.audio_files != artifacts.audio_files
                        || current.publication_time != artifacts.publication_time
                        || current.media_issues != artifacts.media_issues
                        || current.missing_attachments != artifacts.missing_attachments
                        || current.missing_subtitle_tracks != artifacts.missing_subtitle_tracks
                        || current.video_audio != artifacts.video_audio
                    {
                        let current = &mut next.tasks[index];
                        current.media_files.clone_from(&artifacts.media_files);
                        current.subtitle_files.clone_from(&artifacts.subtitle_files);
                        current.audio_files.clone_from(&artifacts.audio_files);
                        current.publication_time = artifacts.publication_time;
                        current.media_issues.clone_from(&artifacts.media_issues);
                        current.missing_attachments.clone_from(&artifacts.missing_attachments);
                        current.missing_subtitle_tracks.clone_from(&artifacts.missing_subtitle_tracks);
                        current.video_audio.clone_from(&artifacts.video_audio);
                        if let Err(error) = runtime.commit(next.clone()) {
                            result = Err(error);
                        }
                    }
                }
                let needed_for_merge = matches!(result, Ok(DownloadOutcome::Archived))
                    && next.tasks.iter().any(|candidate| {
                        matches!(candidate.status, Status::Waiting | Status::Paused)
                            && candidate
                                .batch_merge
                                .as_ref()
                                .is_some_and(|merge| merge.inputs.contains(&task.id))
                    });
                let current = &mut next.tasks[index];
                current.speed = None;
                current.eta = None;
                current.publish_pending = matches!(
                    result,
                    Ok(DownloadOutcome::Published(_) | DownloadOutcome::Staged)
                );
                let mut pending = false;
                if let Some(artifacts) = result.as_ref().ok().and_then(DownloadOutcome::artifacts) {
                    if let Err(error) =
                        archive::stage(&mut runtime.db, &current.id, &artifacts.entries)
                    {
                        eprintln!("{}", archive_db_error(error));
                    }
                }
                if result.is_ok() {
                    current.network_retry = None;
                    if let Some((site, deadline)) = recovered_site {
                        site_limits::recover(&mut next.site_limits, &site, Some(deadline));
                    }
                }
                match result {
                    Ok(DownloadOutcome::Archived) => {
                        current.status = if needed_for_merge {
                            Status::Waiting
                        } else {
                            Status::Archived
                        };
                        current.ignore_archive |= needed_for_merge;
                        current.progress = None;
                        current.error = None;
                    }
                    Ok(DownloadOutcome::Filtered(reason)) => {
                        current.status = Status::Filtered;
                        current.progress = None;
                        current.error = Some(reason.message().into());
                        current.diagnostics = None;
                    }
                    Ok(DownloadOutcome::Limited { result, artifacts }) => {
                        pending = artifacts.is_some();
                        current.status = Status::Limited;
                        current.progress = None;
                        current.error = None;
                        current.size_result = Some(result);
                    }
                    Ok(DownloadOutcome::Published(_) | DownloadOutcome::Staged) => {
                        trace.enter(DiagnosticStage::Saving);
                        let output = if offline {
                            Err(DESTINATION_UNAVAILABLE.into())
                        } else {
                            publish_in_queue(&mut runtime, &mut next, index)
                        };
                        let current = &mut next.tasks[index];
                        match output {
                            Ok(output) => {
                                mark_completed(current, output, &mut next.download_batches)
                            }
                            Err(error) if error == DESTINATION_UNAVAILABLE => {
                                hold_for_destination(&mut runtime, current);
                                pending = true;
                            }
                            Err(error) => {
                                // Finish saving an intact result on retry, including after moving it.
                                pending = select_output(current, &staging_dir(current)).is_ok();
                                current.publish_pending = pending;
                                apply_task_failure(current, trace, &error);
                            }
                        }
                    }
                    Err(_) if offline && current.recording_seconds.is_none() => {
                        current.publish_pending = task.publish_pending;
                        pending = task.publish_pending;
                        hold_for_destination(&mut runtime, current);
                    }
                    Err(error) => {
                        let mut diagnostics = task_failure_trace(current, trace, &error);
                        let limited_site = (probe_http_status(&error) == Some(429))
                            .then(|| site_limits::site_for_task(current))
                            .flatten();
                        if let Some(site) = &limited_site {
                            site_limits::record(&mut next.site_limits, site, now_seconds());
                        }
                        let retries = current
                            .options
                            .transfer
                            .retries
                            .unwrap_or(next.settings.connection.retries);
                        if limited_site.is_some()
                            && retries > 0
                            && !current.rate_limit_retry_used
                            && current.recording_seconds.is_none()
                        {
                            current.rate_limit_retry_used = true;
                            current.status = Status::Waiting;
                            current.progress = None;
                            current.error = None;
                            current.diagnostics = None;
                        } else if let Some(retry) = network_failure
                            .filter(|_| {
                                limited_site.is_none()
                                    && retries > 0
                                    && next.settings.connection.auto_retry_downloads
                                    && current.recording_seconds.is_none()
                                    && !crate::live_recording::can_record(
                                        &current.options,
                                        &current.item,
                                    )
                            })
                            .and_then(|reason| {
                                crate::network_retry::Retry::next(
                                    current.network_retry,
                                    reason,
                                    now_seconds(),
                                )
                            })
                        {
                            current.network_retry = Some(retry);
                            requeue_task(current);
                        } else {
                            if limited_site.is_none() && can_retry_network_failure(current) {
                                diagnostics.retryable_network =
                                    network_failure.or_else(|| diagnostics.retryable_http_failure());
                            }
                            set_task_failure(current, diagnostics, &error);
                        }
                    }
                }
                let current = &mut next.tasks[index];
                let published = current.status == Status::Done;
                if let Some(batch) = current
                    .batch_id
                    .as_ref()
                    .and_then(|id| next.download_batches.get_mut(id))
                {
                    if current.status == Status::Failed && batch.failure_limit.is_some() {
                        batch.failures = batch.failures.saturating_add(1);
                    }
                    if current.status == Status::Archived && batch.stop_on_archive {
                        batch.archive_boundary =
                            Some(current.item.title.chars().take(100).collect());
                    }
                    if current.status == Status::Filtered && batch.stop_on_filtered {
                        batch.filter_boundary =
                            Some(current.item.title.chars().take(100).collect());
                    }
                }
                let committed = if pending {
                    runtime.commit(next)
                } else {
                    runtime.commit_archive(next, &[(&task.id, published)])
                };
                if let Err(error) = committed {
                    eprintln!("{error}");
                }
            }
        } else {
            let _ = fs::remove_dir_all(staging_dir(task));
        }
        drop(runtime);
        self.kick();
    }

    pub fn subscriptions(&self) -> Vec<SubscriptionView> {
        let runtime = self.state.lock().expect("queue lock");
        let now = now_seconds();
        runtime
            .snapshot
            .subscriptions
            .iter()
            .map(|item| {
                let until = site_limits::url_deadline(&runtime.snapshot.site_limits, &item.url)
                    .filter(|at| *at > now);
                item.view(
                    runtime.checking_subscriptions.contains(&item.id),
                    until,
                    Path::new(&runtime.snapshot.settings.destination),
                )
            })
            .collect()
    }

    pub fn add_subscription(&self, input: NewSubscription) -> Result<String, String> {
        let subscription = Subscription::new(input)?;
        let id = subscription.id.clone();
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        next.settings
            .connection
            .validate_download_speed(&subscription.options.transfer)?;
        if next.subscriptions.len() >= crate::subscriptions::MAX_SUBSCRIPTIONS {
            return Err(format!(
                "最多可保存 {} 个订阅来源",
                crate::subscriptions::MAX_SUBSCRIPTIONS
            ));
        }
        if next
            .subscriptions
            .iter()
            .any(|item| item.url == subscription.url)
        {
            return Err("这个来源已经在订阅列表中".into());
        }
        next.subscriptions.push(subscription);
        runtime.commit(next)?;
        Ok(id)
    }

    pub fn subscription_action(&self, id: &str, action: &str) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let index = next
            .subscriptions
            .iter()
            .position(|item| item.id == id)
            .ok_or("找不到这个订阅")?;
        match action {
            "enable" => next.subscriptions[index].enabled = true,
            "disable" => next.subscriptions[index].enabled = false,
            "remove" => {
                next.subscriptions.remove(index);
                return runtime.commit_with(next, |transaction| {
                    subscription_runs::delete(transaction, id)
                });
            }
            _ => return Err("未知的订阅操作".into()),
        }
        runtime.commit(next)
    }

    pub fn update_subscription_rules(
        &self,
        id: &str,
        rules: SubscriptionRules,
        recheck_existing: bool,
    ) -> Result<(), String> {
        rules.validate()?;
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.checking_subscriptions.contains(id) {
            return Err("正在检查来源，请等本次检查完成后再保存".into());
        }
        let mut next = runtime.snapshot.clone();
        let item = next
            .subscriptions
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or("找不到这个订阅")?;
        item.replace_rules(rules, recheck_existing);
        runtime.commit(next)
    }

    pub fn update_subscription_audio_preference(
        &self,
        id: &str,
        preference: AudioPreference,
    ) -> Result<(), String> {
        preference.validate()?;
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.checking_subscriptions.contains(id) {
            return Err("正在检查来源，请等本次检查完成后再保存".into());
        }
        let mut next = runtime.snapshot.clone();
        let item = next
            .subscriptions
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or("找不到这个订阅")?;
        if !item.options.supports_audio_preference() {
            return Err("这个订阅的导出设置不使用音轨偏好".into());
        }
        item.options.audio_preference = preference.normalized();
        runtime.commit(next)
    }

    pub fn update_subscription_subtitles(
        &self,
        id: &str,
        settings: crate::subscriptions::subtitles::Settings,
    ) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.checking_subscriptions.contains(id) {
            return Err("正在检查来源，请等本次检查完成后再保存".into());
        }
        let mut next = runtime.snapshot.clone();
        let item = next
            .subscriptions
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or("找不到这个订阅")?;
        settings.apply(&mut item.options)?;
        runtime.commit(next)
    }

    pub fn update_subscription_destination(
        &self,
        id: &str,
        destination: SubscriptionDestination,
    ) -> Result<(), String> {
        destination.validate()?;
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.checking_subscriptions.contains(id) {
            return Err("正在检查来源，请等本次检查完成后再保存".into());
        }
        let mut next = runtime.snapshot.clone();
        let item = next
            .subscriptions
            .iter_mut()
            .find(|item| item.id == id)
            .ok_or("找不到这个订阅")?;
        item.destination = destination;
        if item.error.as_deref() == Some(crate::subscriptions::destination::UNAVAILABLE) {
            item.error = None;
            item.last_checked_at = None;
        }
        runtime.commit(next)
    }

    pub fn subscription_folder(&self, id: &str) -> Result<PathBuf, String> {
        let (path, must_exist) = {
            let runtime = self.state.lock().expect("queue lock");
            let item = runtime
                .snapshot
                .subscriptions
                .iter()
                .find(|item| item.id == id)
                .ok_or("找不到这个订阅")?;
            let default = Path::new(&runtime.snapshot.settings.destination);
            (
                item.destination_override(default)
                    .unwrap_or_else(|| default.to_path_buf()),
                item.destination.custom_path().is_some(),
            )
        };
        if must_exist {
            crate::model::validate_selected_directory(&path)
                .map_err(|_| crate::subscriptions::destination::UNAVAILABLE)?;
        } else {
            output_folders::create_destination(&path)
                .map_err(|error| format!("无法创建订阅保存文件夹。{error}"))?;
        }
        Ok(path)
    }

    pub fn due_subscriptions(&self) -> Vec<String> {
        let runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return Vec::new();
        }
        let now = now_seconds();
        let mut selected_recovery_sites = HashSet::new();
        runtime
            .snapshot
            .subscriptions
            .iter()
            .filter(|item| item.due(now) && !runtime.checking_subscriptions.contains(&item.id))
            .filter(|item| {
                let Some(site) = site_limits::site_for_url(&item.url) else {
                    return false;
                };
                runtime.site_probe_wait(&site, now).is_none()
                    && (!runtime.snapshot.site_limits.contains_key(&site)
                        || selected_recovery_sites.insert(site))
            })
            .take(2usize.saturating_sub(runtime.checking_subscriptions.len()))
            .map(|item| item.id.clone())
            .collect()
    }

    pub async fn check_subscription(&self, id: String) -> Result<(), String> {
        self.check_subscription_with_mode(id, false).await
    }

    pub async fn check_subscription_with_mode(
        &self,
        id: String,
        force_full: bool,
    ) -> Result<(), String> {
        let (item, site, permit) = {
            let mut runtime = self.state.lock().expect("queue lock");
            let item = runtime
                .snapshot
                .subscriptions
                .iter()
                .find(|item| item.id == id)
                .cloned()
                .ok_or("找不到这个订阅")?;
            if !item.enabled {
                return Err("请先启用这个订阅".into());
            }
            if runtime.checking_subscriptions.contains(&id) {
                return Ok(());
            }
            let site = site_limits::site_for_url(&item.url).ok_or("订阅来源链接无效")?;
            let permit = self
                .reserve_site_probe(&mut runtime, site.clone(), Some(id.clone()))
                .map_err(|wait| wait.message.to_owned())?;
            (item, site, permit)
        };
        let today = chrono::Utc::now().date_naive();
        let analysis = self
            .scan_subscription_source(&item, force_full, today, &site)
            .await;
        let result = self.finish_subscription(&id, analysis, Some(&permit), today);
        drop(permit);
        self.kick();
        result
    }

    fn finish_subscription(
        &self,
        id: &str,
        result: Result<SubscriptionScan, String>,
        permit: Option<&SiteProbe>,
        today: chrono::NaiveDate,
    ) -> Result<(), String> {
        use subscription_runs::{CheckStatus, Summary};

        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let checked_at = now_seconds();
        let outcome = subscription_check::outcome(&result);
        let (site_changed, rate_limited_until) = permit.map_or((false, None), |permit| {
            permit.apply(&mut next.site_limits, outcome, checked_at)
        });
        let Some(index) = next
            .subscriptions
            .iter()
            .position(|item| item.id == id && item.enabled)
        else {
            if site_changed {
                runtime.commit(next)?;
            }
            return Ok(());
        };
        let item = &mut next.subscriptions[index];
        let limited = outcome == SiteProbeResult::Limited;
        item.begin_check_result(checked_at, limited);
        let first_new_task = next.tasks.len();
        let mut rows = Vec::new();
        let mut planning_failure = None;
        let result = result.and_then(|scan| {
            subscription_check::validate_scan(item, &next.settings, &scan)?;
            Ok(scan)
        });
        match result {
            Ok(scan) => {
                if let Err(error) = subscription_check::apply_scan(
                    item,
                    &mut next.tasks,
                    &next.settings,
                    scan,
                    checked_at,
                    today,
                    |decision| rows.push(decision),
                ) {
                    next.tasks.clone_from(&runtime.snapshot.tasks);
                    item.clone_from(&runtime.snapshot.subscriptions[index]);
                    item.begin_check_result(checked_at, limited);
                    item.error = Some(error.clone());
                    rows.clear();
                    planning_failure = Some(error);
                }
            }
            Err(error) => item.error = Some(error),
        }
        let batch_id = (!next.tasks[first_new_task..].is_empty()).then(|| {
            let queued = next.tasks.len() - first_new_task;
            assign_download_batch(
                &mut next.download_batches,
                &mut next.tasks[first_new_task..],
                DownloadBatch {
                    title: item.name.clone(),
                    submission: Some(BatchSubmission {
                        at: checked_at,
                        queued,
                        skipped: 0,
                        reused: item.last_reused,
                    }),
                    ..Default::default()
                },
            )
        });
        let status = if limited {
            CheckStatus::RateLimited
        } else if item.error.is_some() && rows.is_empty() {
            CheckStatus::Failed
        } else if item.error.is_some()
            || item.last_scan_end == Some(SubscriptionScanEnd::Incomplete)
        {
            CheckStatus::Partial
        } else {
            CheckStatus::Complete
        };
        let summary = Summary {
            checked_at,
            status,
            scanned: item.last_scanned,
            added: item.last_added,
            reused: item.last_reused,
            filtered: item.last_filtered,
            below_engagement: item.last_below_engagement,
            waiting_live: item.waiting_live.len(),
            end: item.last_scan_end,
            message: item.error.clone(),
            rate_limited_until,
            batch_id,
            row_count: rows.len(),
        };
        let summary_json = serde_json::to_string(&summary).map_err(|error| error.to_string())?;
        let rows_json = serde_json::to_string(&rows).map_err(|error| error.to_string())?;
        runtime.commit_with(next, |transaction| {
            subscription_runs::insert(transaction, id, &summary_json, &rows_json)
        })?;
        planning_failure.map_or(Ok(()), Err)
    }

    pub fn begin_shutdown(&self) -> Option<Duration> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return (!runtime.workers.is_empty()).then_some(Duration::ZERO);
        }
        runtime.stopping = true;
        self.refresh_scheduled_wake(&mut runtime, now_seconds());
        if runtime.workers.is_empty() {
            return None;
        }
        // Transfer updates normally stay in memory. Persist them before cancelling workers.
        let checkpoint = runtime.snapshot.clone();
        if let Err(error) = runtime.commit(checkpoint) {
            eprintln!("{error}");
        }
        let mut saving = false;
        for task in &runtime.snapshot.tasks {
            if let Some(worker) = runtime.workers.get(&task.id) {
                if task.status.running() && task.recording_seconds.is_some() {
                    worker.finish_recording.send_replace(true);
                    saving = true;
                } else {
                    worker.cancel.send_replace(true);
                }
            }
        }
        Some(Duration::from_secs(if saving { 45 } else { 4 }))
    }

    pub fn has_workers(&self) -> bool {
        !self.state.lock().expect("queue lock").workers.is_empty()
    }
}

fn archive_db_error(error: rusqlite::Error) -> String {
    format!("无法读取或更新下载归档。{error}")
}

fn mark_completed(task: &mut Task, output: PathBuf, batches: &mut BTreeMap<String, DownloadBatch>) {
    task.network_retry = None;
    if !task.options.remove_ranges.is_empty() {
        let _ = fs::remove_file(published_dir(task).join(crate::segment_removal::CHECKPOINT));
    }
    if let Some(batch) = task
        .batch_id
        .as_ref()
        .and_then(|id| batches.get_mut(id))
        .filter(|batch| batch.success_limit.is_some())
    {
        batch.completed = batch.completed.saturating_add(1);
    }
    if let Some(mut time) = task.publication_time {
        time.apply_to_directories(&published_dir(task), task.options.advanced.split_chapters);
        task.publication_time = Some(time);
    }
    task.status = Status::Done;
    task.waiting_for_destination = false;
    task.publish_pending = false;
    task.completed_at = Some(now_seconds());
    task.output_path = Some(output.to_string_lossy().into_owned());
    task.progress = Some(100.0);
    task.download_step = None;
    task.error = None;
    task.size_result = None;
}

async fn complete_subscription_items(
    tools: &Tools,
    mut analysis: Analysis,
    known: &HashSet<String>,
    connection: &crate::connection::Connection,
    site: &str,
    subtitle_filter: Option<&crate::model::source_subtitles::Rule>,
    needs_metadata: impl Fn(&MediaItem) -> bool,
) -> Result<Analysis, String> {
    let mut failed = HashSet::new();
    for items in analysis.items.chunks_mut(6) {
        let mut jobs = tokio::task::JoinSet::new();
        for (index, media) in items.iter().enumerate() {
            let identity = media.identity();
            if needs_metadata(media)
                && !known.contains(&crate::subscriptions::checked_item_key(&identity))
            {
                let same_site = site_limits::site_for_url(&media.url).as_deref() == Some(site);
                let (tools, connection, media) = (tools.clone(), connection.clone(), media.clone());
                let subtitle_filter = subtitle_filter.cloned();
                jobs.spawn(async move {
                    (
                        index,
                        identity,
                        same_site,
                        tools
                            .complete_subscription_metadata(media, &connection, subtitle_filter.as_ref())
                            .await,
                    )
                });
            }
        }
        while let Some(job) = jobs.join_next().await {
            let (index, identity, same_site, result) = job.map_err(|_| "订阅条目解析中断")?;
            match result {
                Ok(item) => items[index] = item,
                Err(error) if same_site && probe_http_status(&error) == Some(429) => {
                    return Err(error)
                }
                Err(_) => {
                    failed.insert(identity);
                }
            }
        }
    }
    if !failed.is_empty() {
        analysis
            .items
            .retain(|item| !failed.contains(&item.identity()));
        analysis.warnings.insert(
            0,
            format!("{} 项的详细信息未能读取，下次检查时会重试", failed.len()),
        );
    }
    Ok(analysis)
}

async fn refresh_waiting_live(
    tools: &Tools,
    scan: &mut SubscriptionScan,
    waiting: Vec<MediaItem>,
    known: &HashSet<String>,
    connection: &crate::connection::Connection,
    site: &str,
    subtitle_filter: Option<&crate::model::source_subtitles::Rule>,
) -> Result<(), String> {
    let positions: HashMap<_, _> = scan
        .analysis
        .items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.identity(), index))
        .collect();
    let targets: Vec<_> = waiting
        .into_iter()
        // An address through a playlist position can change when the source is reordered.
        .filter(|item| item.playlist_index.is_none())
        .filter(|item| {
            positions.get(&item.identity()).is_none_or(|&index| {
                !matches!(
                    scan.analysis.items[index].live_status.as_deref(),
                    Some("was_live" | "not_live")
                )
            })
        })
        .take(subscription_live::RECHECK_LIMIT)
        .collect();
    if targets.is_empty() {
        return Ok(());
    }
    scan.refreshed_waiting = targets.iter().map(MediaItem::identity).collect();
    let refreshed = complete_subscription_items(
        tools,
        Analysis {
            items: targets,
            warnings: Vec::new(),
        },
        known,
        connection,
        site,
        subtitle_filter,
        |_| true,
    )
    .await?;
    for item in refreshed.items {
        if let Some(&index) = positions.get(&item.identity()) {
            // A fresh list status is stronger evidence than a detail response with no status.
            if item.live_status.is_some() {
                scan.analysis.items[index] = item;
            }
        } else {
            scan.analysis.items.push(item);
        }
    }
    Ok(())
}

fn equivalent_output(task: &Task, media: &MediaItem, destination: &Path, recipe: &Value) -> bool {
    if task.batch_merge.is_some() {
        return false;
    }
    prevents_duplicate(task, media)
        && same_destination(destination, Path::new(&task.destination))
        && effective_recipe(&task.options, &task.item).is_ok_and(|key| &key == recipe)
}

fn index_task_outputs(tasks: &[Task]) -> HashMap<String, Vec<usize>> {
    let mut by_identity = HashMap::<String, Vec<usize>>::new();
    for (index, task) in tasks.iter().enumerate() {
        if task.status != Status::Failed {
            by_identity
                .entry(task.item.identity())
                .or_default()
                .push(index);
        }
    }
    by_identity
}

fn equivalent_task(
    tasks: &[Task],
    candidates: &[usize],
    media: &MediaItem,
    destination: &Path,
    recipe: &Value,
) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .filter(|&index| equivalent_output(&tasks[index], media, destination, recipe))
        .min_by_key(|&index| {
            let task = &tasks[index];
            (task.status != Status::Done, task.skipped_fragments)
        })
}

fn apply_task_failure(task: &mut Task, trace: TraceBuilder, message: &str) {
    let diagnostics = task_failure_trace(task, trace, message);
    set_task_failure(task, diagnostics, message);
}

fn task_failure_trace(task: &Task, trace: TraceBuilder, message: &str) -> DiagnosticTrace {
    if task.batch_merge.is_some() {
        trace.failed(&format!("本地合并失败。{message}"))
    } else {
        trace.failed(message)
    }
}

fn set_task_failure(task: &mut Task, diagnostics: DiagnosticTrace, message: &str) {
    task.status = Status::Failed;
    task.network_retry = None;
    task.error = Some(if task.batch_merge.is_some() {
        message.to_owned()
    } else {
        diagnostics.summary()
    });
    task.diagnostics = Some(diagnostics);
}

pub(crate) fn validate_enqueue(
    items: &[MediaItem],
    options: &DownloadOptions,
    destination: Option<&Path>,
    scheduled_at: Option<u64>,
) -> Result<(), String> {
    options.validate()?;
    if scheduled_at.is_some_and(|at| !(1..=MAX_SCHEDULED_AT).contains(&at)) {
        return Err("计划开始时间无效".into());
    }
    if let Some(destination) = destination {
        crate::model::validate_selected_directory(destination)?;
    }
    if items.is_empty() {
        return Err("请选择要下载的条目".into());
    }
    if !options.hls_sections.is_empty() && items.len() != 1 {
        return Err("每次为一条媒体选择 HLS 分段".into());
    }
    for item in items {
        crate::live_recording::validate_source(options, item)?;
    }
    Ok(())
}

pub(crate) fn retry_trace(task: &Task) -> std::borrow::Cow<'_, DiagnosticTrace> {
    task.diagnostics.as_ref().map_or_else(
        || {
            std::borrow::Cow::Owned(DiagnosticTrace::legacy(
                task.error.as_deref().unwrap_or_default(),
            ))
        },
        std::borrow::Cow::Borrowed,
    )
}

fn validate_retry_target(task: &Task, worker_active: bool) -> Result<(), String> {
    if task.batch_merge.is_some() {
        return Err("请在队列直接重试合并，或从下载选项重新创建合并任务".into());
    }
    if !matches!(task.status, Status::Failed | Status::Filtered) || worker_active {
        return Err("任务状态已变化，请从队列重新打开下载选项".into());
    }
    if task.output_path.is_some() || recovered_output(task).is_some() {
        return Err("原任务已有成品，请保留记录并从链接新建任务".into());
    }
    Ok(())
}

fn refreshed_retry_media(original: &MediaItem, metadata: MediaItem) -> Result<MediaItem, String> {
    let original_url = web_url(&original.url).ok_or("原任务的链接已失效")?;
    if web_url(&metadata.url).as_ref() != Some(&original_url)
        || metadata.playlist_index != original.playlist_index
    {
        return Err("重试须使用原任务的媒体条目".into());
    }
    let orientation = metadata
        .video_orientation()
        .or_else(|| original.video_orientation());
    Ok(MediaItem {
        duration: metadata.duration,
        published_on: metadata.published_on.or(original.published_on.clone()),
        archive_keys: if metadata.archive_keys.is_empty() {
            original.archive_keys.clone()
        } else {
            metadata.archive_keys
        },
        view_count: metadata.view_count.or(original.view_count),
        like_count: metadata.like_count.or(original.like_count),
        comment_count: metadata.comment_count.or(original.comment_count),
        license: metadata.license.or(original.license.clone()),
        availability: metadata.availability.or(original.availability),
        heights: metadata.heights,
        source_resolution: metadata.source_resolution.or(original.source_resolution),
        orientation,
        is_flat: metadata.is_flat,
        replay_chat: metadata.replay_chat,
        douyin_guest_playback: metadata.douyin_guest_playback,
        subtitles: metadata.subtitles,
        live_status: metadata.live_status,
        scheduled_live_at: metadata.scheduled_live_at,
        ..original.clone()
    })
}

fn plan_retry(
    snapshot: &Snapshot,
    existing: &HashMap<String, Vec<usize>>,
    original: &Task,
    item: MediaItem,
    options: &DownloadOptions,
    destination: Option<&Path>,
    scheduled_at: Option<u64>,
) -> Result<PlannedItem, String> {
    let creating_original = destination.is_some_and(|path| {
        path == Path::new(&original.destination)
            && !original.require_existing_destination
            && path.is_absolute()
            && fs::symlink_metadata(path)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    });
    validate_enqueue(
        std::slice::from_ref(&item),
        options,
        destination.filter(|_| !creating_original),
        scheduled_at,
    )?;
    let plan = plan_items_indexed(snapshot, existing, vec![item], options, destination)?;
    let planned = plan.into_iter().next().ok_or("找不到可重试的媒体条目")?;
    if planned.duplicate_id.is_some() {
        return Err("队列或历史记录已有相同下载，请修改下载选项或保存位置".into());
    }
    Ok(planned)
}

fn new_retry_task(
    original: &Task,
    planned: PlannedItem,
    options: DownloadOptions,
    using_destination: bool,
    scheduled_at: Option<u64>,
    reserved: &mut Reservations,
) -> Result<Task, String> {
    // The new ID keeps an edited recipe isolated from the previous attempt's partial output.
    let same_source = attachment_recovery::same_source(&original.item, &planned.item);
    let mut task = new_task(planned.item, options, planned.destination, reserved)?;
    task.require_existing_destination = original.require_existing_destination && using_destination;
    task.scheduled_at = scheduled_at;
    task.ignore_archive = original.ignore_archive;
    task.batch_id.clone_from(&original.batch_id);
    task.subscription_origins
        .clone_from(&original.subscription_origins);
    if same_source {
        task.attachment_recovery_sources
            .clone_from(&original.attachment_recovery_sources);
    }
    Ok(task)
}

fn requeue_from_start(task: &mut Task, active: bool) -> Result<Option<PathBuf>, String> {
    if active {
        return Err("任务正在停止，请稍后再从头下载。".into());
    }
    if task.batch_merge.is_some()
        || task.recording_seconds.is_some()
        || task.publish_pending
        || task.output_path.is_some()
        || recovered_output(task).is_some()
    {
        return Err("此任务正在保存成品或已有完成结果，请使用原任务继续处理。".into());
    }
    let previous = retry_staging_directory(task);
    task.staging_folder = Some(new_staging_folder_name());
    requeue_task(task);
    task.progress = None;
    task.speed = None;
    task.eta = None;
    task.download_step = None;
    task.network_retry = None;
    task.rate_limit_retry_used = false;
    task.size_result = None;
    task.publication_time = None;
    task.media_issues.clear();
    task.missing_attachments.clear();
    task.missing_subtitle_tracks.clear();
    task.skipped_fragments = false;
    task.video_audio.clear();
    task.media_files.clear();
    task.audio_files.clear();
    task.subtitle_files.clear();
    Ok(previous)
}

fn retry_staging_directory(task: &Task) -> Option<PathBuf> {
    (Uuid::parse_str(&task.id).is_ok() && Path::new(&task.destination).is_absolute())
        .then(|| staging_dir(task))
}

fn new_staging_folder_name() -> String {
    format!("move-{}", Uuid::new_v4().simple())
}

fn discard_retry_staging(directory: PathBuf) {
    if directory
        .parent()
        .and_then(|parent| fs::symlink_metadata(parent).ok())
        .is_some_and(|metadata| metadata.file_type().is_dir())
    {
        let _ = fs::remove_dir_all(directory);
    }
}

fn commit_retry_replacements(
    runtime: &mut Runtime,
    mut next: Snapshot,
    replacements: &HashMap<String, String>,
) -> Result<(), String> {
    for merge in next
        .tasks
        .iter_mut()
        .filter_map(|task| task.batch_merge.as_mut())
    {
        for input in &mut merge.inputs {
            if let Some(replacement) = replacements.get(input) {
                input.clone_from(replacement);
            }
        }
    }
    let finalized = replacements
        .keys()
        .map(|id| (id.as_str(), false))
        .collect::<Vec<_>>();
    runtime.commit_archive(next, &finalized)
}

fn plan_items(
    snapshot: &Snapshot,
    items: Vec<MediaItem>,
    options: &DownloadOptions,
    destination_override: Option<&Path>,
    allow_duplicate: bool,
) -> Result<Vec<PlannedItem>, String> {
    let existing = if allow_duplicate {
        HashMap::new()
    } else {
        index_task_outputs(&snapshot.tasks)
    };
    plan_items_indexed(snapshot, &existing, items, options, destination_override)
}

fn plan_items_indexed(
    snapshot: &Snapshot,
    existing: &HashMap<String, Vec<usize>>,
    items: Vec<MediaItem>,
    options: &DownloadOptions,
    destination_override: Option<&Path>,
) -> Result<Vec<PlannedItem>, String> {
    snapshot
        .settings
        .connection
        .validate_download_speed(&options.transfer)?;
    let clips = options.clip_ranges();
    let mut plan = Vec::new();
    let mut seen = HashSet::new();
    for mut item in items {
        normalize_media_source(&mut item)?;
        if options.mode == Mode::Chat {
            crate::replay_chat::validate_source(&item)?;
        }
        let identity = item.identity();
        if !seen.insert(identity.clone()) {
            continue;
        }
        validate_clip_bounds(&item, &clips)?;
        let destination = destination_override.map_or_else(
            || task_destination(&item, &snapshot.settings),
            Path::to_path_buf,
        );
        let duplicate = if let Some(candidates) = existing.get(&identity) {
            let recipe = effective_recipe(options, &item)?;
            equivalent_task(&snapshot.tasks, candidates, &item, &destination, &recipe)
                .map(|index| &snapshot.tasks[index])
        } else {
            None
        };
        plan.push(PlannedItem {
            item,
            destination,
            duplicate_id: duplicate.map(|task| task.id.clone()),
            duplicate_skipped_fragments: duplicate.is_some_and(|task| task.skipped_fragments),
        });
    }
    Ok(plan)
}

fn normalize_media_source(item: &mut MediaItem) -> Result<(), String> {
    item.url = web_url(&item.url)
        .ok_or("下载条目包含无效链接")?
        .to_string();
    if item.playlist_index == Some(0) {
        return Err("下载条目包含无效的播放列表编号".into());
    }
    Ok(())
}

fn validate_clip_bounds(item: &MediaItem, clips: &[crate::clips::ClipRange]) -> Result<(), String> {
    if !clips.is_empty() && matches!(item.live_status.as_deref(), Some("is_live" | "is_upcoming")) {
        return Err(format!("请等待「{}」直播结束后再截取片段", item.title));
    }
    if let Some((index, _)) = clips.iter().enumerate().find(|(_, clip)| {
        item.duration
            .is_some_and(|duration| clip.end > duration + 0.5)
    }) {
        return Err(format!(
            "片段 {} 的结束时间超过了「{}」的时长",
            index + 1,
            item.title
        ));
    }
    Ok(())
}

fn task_destination(item: &MediaItem, settings: &Settings) -> PathBuf {
    let mut destination = PathBuf::from(&settings.destination);
    let levels = match &settings.folder_by {
        FolderBy::Flat => &[][..],
        FolderBy::Source => &[FolderPart::Source],
        FolderBy::Author => {
            destination.push(safe_component(
                item.author.as_deref().unwrap_or(&item.source),
            ));
            return destination;
        }
        FolderBy::SourceAuthor => &[FolderPart::Source, FolderPart::Author],
        FolderBy::SourcePlaylist => &[FolderPart::Source, FolderPart::Playlist],
        FolderBy::PublicationMonth => &[FolderPart::PublicationMonth],
        FolderBy::Custom(parts) => parts.as_slice(),
    };
    let date = item
        .published_on
        .as_deref()
        .filter(|date| crate::model::valid_iso_date(date));
    for level in levels {
        let name = match level {
            FolderPart::Source => &item.source,
            FolderPart::Author => item.author.as_deref().unwrap_or("未知作者"),
            FolderPart::Playlist => item.playlist_title.as_deref().unwrap_or("未归入合集"),
            FolderPart::PublicationYear => date.map_or("未知年份", |value| &value[..4]),
            FolderPart::PublicationMonth => date.map_or("未知月份", |value| &value[..7]),
            FolderPart::PublicationDate => date.unwrap_or("未知日期"),
            FolderPart::Named(name) => name,
        };
        destination.push(safe_component(name));
    }
    destination
}

fn output_directories(tasks: &[Task]) -> Reservations {
    let mut reserved = Reservations::default();
    for task in tasks {
        reserved.remember(&published_dir(task));
    }
    reserved
}

fn new_task(
    mut item: MediaItem,
    options: DownloadOptions,
    destination: PathBuf,
    reserved: &mut Reservations,
) -> Result<Task, String> {
    item.formats.clear();
    item.chapters.clear();
    item.link_times.clear();
    let mut task = Task {
        id: String::new(),
        item,
        options,
        status: Status::Waiting,
        destination: destination.to_string_lossy().into_owned(),
        folder_name: None,
        staging_folder: None,
        require_existing_destination: false,
        waiting_for_destination: false,
        publish_pending: false,
        output_path: None,
        relocated_directory: None,
        error: None,
        diagnostics: None,
        failure_summary: None,
        progress: None,
        speed: None,
        eta: None,
        download_step: None,
        recording_seconds: None,
        next_live_check_at: None,
        scheduled_at: None,
        rate_limited_until: None,
        waiting_for_site_download_limit: None,
        waiting_for_site_recovery: false,
        rate_limit_retry_used: false,
        site_limit_retry_available: false,
        network_retry_available: false,
        network_retry: None,
        completed_at: None,
        publication_time: None,
        media_issues: Vec::new(),
        missing_attachments: Vec::new(),
        missing_subtitle_tracks: Vec::new(),
        attachment_recovery_sources: Vec::new(),
        skipped_fragments: false,
        video_audio: BTreeMap::new(),
        ignore_archive: false,
        media_files: Vec::new(),
        subtitle_files: Vec::new(),
        subtitle_translations: BTreeMap::new(),
        bilingual_subtitle_translations: Default::default(),
        subtitle_translation_tracks: Default::default(),
        transcription_files: Vec::new(),
        transcription_sources: BTreeMap::new(),
        automatic_transcription: None,
        automatic_transcription_checkpoints: BTreeMap::new(),
        automatic_transcription_progress: None,
        audio_files: Vec::new(),
        size_result: None,
        ignore_size_limits: false,
        batch_merge: None,
        batch_id: None,
        subscription_origins: Vec::new(),
    };
    if let Some(style) = task.options.advanced.task_folder_style {
        task.folder_name = Some(reserved.name(
            &destination,
            &task.item.title,
            task.item.source_index.or(task.item.playlist_index),
            style,
        )?);
        task.id = Uuid::new_v4().to_string();
        return Ok(task);
    }
    loop {
        task.id = Uuid::new_v4().to_string();
        let directory = published_dir(&task);
        if reserved.reserve(&directory)? {
            return Ok(task);
        }
    }
}

fn ready_at(task: &Task, limits: &SiteLimits) -> Option<u64> {
    if task.publish_pending {
        task.scheduled_at
    } else {
        task.scheduled_at
            .max(site_limits::deadline(limits, task))
            .max(task.network_retry.map(|retry| retry.at))
    }
}

fn ready_to_start(task: &Task, limits: &SiteLimits, now: u64) -> bool {
    task.status == Status::Waiting && ready_at(task, limits).is_none_or(|at| at <= now)
}

fn merge_ready(task: &Task, statuses: &HashMap<&str, Status>) -> bool {
    task.batch_merge.as_ref().is_none_or(|merge| {
        merge
            .inputs
            .iter()
            .any(|id| !statuses.contains_key(id.as_str()))
            || merge
                .inputs
                .iter()
                .all(|id| statuses.get(id.as_str()) == Some(&Status::Done))
    })
}

fn same_destination(left: &Path, right: &Path) -> bool {
    left == right
        || output_folders::resolve_destination(left) == output_folders::resolve_destination(right)
}

fn effective_recipe(options: &DownloadOptions, item: &MediaItem) -> Result<Value, String> {
    let selector = options.advanced.format_selector();
    let remove_ranges = crate::segment_removal::normalize(&options.remove_ranges)?;
    let subtitle_source_formats = if options.saves_native_subtitles() {
        crate::subtitle_formats::normalize_source_formats(&options.subtitle_source_formats)?
    } else {
        Vec::new()
    };
    let video = options.wants_video().then(|| {
        let mut recipe = json!({
            "container": options.container,
            "editCompatibleMp4": options.edit_compatible_mp4,
            "keepEditingSource": options.keep_editing_source,
            "keepSourceTracks": crate::source_tracks::enabled(options),
            "quality": if selector.is_none() { options.quality } else { None },
            "clips": options.clip_ranges().into_iter().map(|range| [range.start + 0.0, range.end]).collect::<Vec<_>>(),
            "fastClip": options.has_clips() && options.fast_clip,
            "removeRanges": remove_ranges.into_iter().map(|range| [range.start + 0.0, range.end]).collect::<Vec<_>>(),
        });
        if options.allows_silent_video() {
            recipe["allowSilentVideo"] = json!(true);
        }
        recipe
    });
    let audio = (options.mode == Mode::Audio || options.wants_pack_audio()).then(|| {
        let mut recipe = json!({
            "format": options.audio_format,
            "bitrate": (options.audio_quality.is_none()
                && crate::model::audio_formats::Format::find(&options.audio_format).is_some_and(|format| format.bitrate))
                .then_some(options.bitrate),
        });
        if let Some(quality) = options.audio_quality {
            recipe["audioQuality"] = json!(quality);
        }
        if let Some(loudness) = options.audio_loudness {
            recipe["audioLoudness"] = json!(loudness);
        }
        if options.keep_audio_source {
            recipe["keepAudioSource"] = json!(true);
        }
        if options.mode == Mode::Audio && options.has_clips() {
            recipe["clips"] = json!(options.clip_ranges().into_iter()
                .map(|range| [range.start + 0.0, range.end]).collect::<Vec<_>>());
            recipe["fastClip"] = json!(options.fast_clip);
        }
        recipe
    });
    let subtitles = options.wants_subtitles().then(|| {
        let selection = options.subtitle_selection();
        let selection = match &selection {
            SubtitleSelection::Preferred => json!("preferred"),
            SubtitleSelection::Priority(preference) => {
                json!({ "priority": preference.normalized() })
            }
            SubtitleSelection::AllManual => json!("allManual"),
            SubtitleSelection::Tracks(tracks) => json!({ "tracks": tracks }),
            SubtitleSelection::Language(language) => {
                selection.for_item(&item.subtitles).first().map_or_else(
                    || json!({ "language": language }),
                    |track| {
                        json!({ "tracks": [SubtitleChoice {
                            id: track.id.clone(),
                            automatic: track.automatic,
                        }] })
                    },
                )
            }
        };
        let mut recipe = json!({
            "saveSidecars": options.saves_subtitle_sidecars(),
            "format": options.subtitle_format,
            "selection": selection,
            "transcribeFallback": options.transcribe_fallback,
        });
        if !subtitle_source_formats.is_empty() {
            recipe["sourceFormats"] = json!(subtitle_source_formats);
        }
        recipe
    });
    let mut advanced = options.advanced.clone();
    advanced.media_tags = advanced.resolved_media_tags(item);
    advanced.write_description |= options.wants_description();
    let mut recipe = json!({
        "mode": options.mode,
        "video": video,
        "audio": audio,
        "subtitles": subtitles,
        "cover": options.wants_cover(),
        "formatSelector": selector,
        "outputTemplate": advanced.output_template(),
        "taskFolderStyle": advanced.task_folder_style,
        "filenameContext": advanced.filename_context_arguments(item),
        "fileTime": advanced.file_time,
        "thumbnailFormat": advanced.thumbnail_format,
        "thumbnailChoice": advanced.thumbnail_choice.as_ref().filter(|choice| choice.matches(item)).map(|choice| (&choice.id, &choice.signature)),
        "advancedArguments": advanced.arguments(options.advanced_target())?,
        "selectionArguments": options.selection.arguments(),
        "afterDownloadTranscription": options.after_download_transcription,
        "recordLive": options.record_live,
        "liveLimitSeconds": options.live_limit_seconds,
        "hlsSections": options.hls_sections,
        "keepFragments": crate::source_fragments::enabled(options),
        "audioPreference": options.active_audio_preference().map(AudioPreference::normalized),
        "videoCodecPreference": options.active_video_codec_preference(),
        "videoPicturePreference": options.active_video_picture_preference(),
    });
    if let Some(filter) = &options.selection.source_subtitle_filter {
        recipe["sourceSubtitleFilter"] = json!(filter.normalized());
    }
    Ok(recipe)
}

fn prevents_duplicate(task: &Task, item: &MediaItem) -> bool {
    if task.status != Status::Done {
        return matches!(task.status, Status::Waiting | Status::Paused) || task.status.running();
    }
    let live = |media: &MediaItem| {
        matches!(
            media.live_status.as_deref(),
            Some("is_live" | "is_upcoming")
        )
    };
    if task.options.record_live || live(item) || live(&task.item) {
        return false;
    }
    completed_output_available(task)
}

fn completed_output_available(task: &Task) -> bool {
    if task.relocated_directory.is_some() {
        return !crate::output_inventory::needs_relink(task);
    }
    task.output_path.as_deref().is_some_and(|path| {
        let path = Path::new(path);
        if path.is_dir() {
            select_output(task, path).is_ok()
        } else {
            path.metadata()
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        }
    })
}

fn recovered_output(task: &Task) -> Option<PathBuf> {
    let directory = published_dir(task);
    output_folders::owns(task, &directory)
        .then(|| select_output(task, &directory).ok())
        .flatten()
}

#[derive(Debug)]
enum PublishError {
    Occupied,
    Failed(String),
}

fn publish(task: &Task) -> Result<PathBuf, PublishError> {
    if DestinationCheck::for_task(task).is_some_and(|target| !target.available()) {
        return Err(PublishError::Failed(DESTINATION_UNAVAILABLE.into()));
    }
    let staging = staging_dir(task);
    let destination = published_dir(task);
    let occupied = || fs::symlink_metadata(&destination).is_ok();
    let output = if output_folders::owns(task, &destination) {
        select_output(task, &destination).map_err(PublishError::Failed)?
    } else {
        if occupied() {
            return Err(PublishError::Occupied);
        }
        let output = select_output(task, &staging).map_err(PublishError::Failed)?;
        let relative = output
            .strip_prefix(&staging)
            .map_err(|_| PublishError::Failed("无法定位成品文件".into()))?;
        let renamed = if task.folder_name.is_some() {
            output_folders::mark_owned(task, &staging).map_err(PublishError::Failed)?;
            output_folders::rename_exclusive(&staging, &destination)
        } else {
            fs::rename(&staging, &destination)
        };
        if let Err(error) = renamed {
            return Err(
                if error.kind() == std::io::ErrorKind::AlreadyExists || occupied() {
                    PublishError::Occupied
                } else if task.folder_name.is_some()
                    && error.kind() == std::io::ErrorKind::Unsupported
                {
                    PublishError::Failed(
                        "该保存位置不支持按标题安全保存。请更换位置或选择「标题 + 任务编号」。"
                            .into(),
                    )
                } else {
                    PublishError::Failed(format!("无法保存成品。{error}"))
                },
            );
        }
        if relative.as_os_str().is_empty() {
            destination.clone()
        } else {
            destination.join(relative)
        }
    };
    if task.options.wants_pack_audio() {
        let _ = crate::pack_audio::remove_journal(&destination);
    }
    Ok(output)
}

fn publish_in_queue(
    runtime: &mut Runtime,
    next: &mut Snapshot,
    index: usize,
) -> Result<PathBuf, String> {
    for _ in 0..32 {
        let task = &next.tasks[index];
        match publish(task) {
            Ok(output) => return Ok(output),
            Err(PublishError::Failed(error)) => return Err(error),
            Err(PublishError::Occupied) => {
                let style = task
                    .options
                    .advanced
                    .task_folder_style
                    .ok_or("成品文件夹已被占用")?;
                let mut reserved = Reservations::default();
                for candidate in next
                    .tasks
                    .iter()
                    .filter(|candidate| candidate.id != task.id)
                {
                    reserved.remember(&published_dir(candidate));
                }
                let name = reserved.name(
                    Path::new(&task.destination),
                    &task.item.title,
                    task.item.source_index.or(task.item.playlist_index),
                    style,
                )?;
                next.tasks[index].folder_name = Some(name);
                // Startup must know the chosen destination if the move completes before the final queue commit.
                runtime.commit(next.clone())?;
            }
        }
    }
    Err("成品文件夹反复被占用，请稍后重试。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::Subtitle, smoke::options};

    #[test]
    fn website_recovery_updates_one_setting_and_preserves_the_rest() {
        use crate::connection::WebsiteSetting;
        use serde_json::{json, to_value};

        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let tools = queue.tools.clone();
        let initial = queue.settings();
        let deserialize = |value| serde_json::from_value::<WebsiteSetting>(value).unwrap();
        queue
            .save_website_setting(
                "https://www.youtube.com/watch?v=fixture",
                deserialize(json!({"kind": "login", "value": {"mode": "anonymous"}})),
                Vec::new(),
            )
            .unwrap();
        queue
            .save_website_setting(
                "youtube.com",
                deserialize(json!({"kind": "network", "value": {"mode": "direct"}})),
                Vec::new(),
            )
            .unwrap();
        queue
            .save_website_setting(
                "example.test:443",
                deserialize(json!({"kind": "network", "value": {"mode": "direct"}})),
                Vec::new(),
            )
            .unwrap();
        queue
            .save_website_setting(
                "bilibili.com",
                deserialize(
                    json!({"kind": "login", "value": {"mode": "browser", "browser": "chrome"}}),
                ),
                Vec::new(),
            )
            .unwrap();
        queue
            .save_website_setting(
                "youtube.com",
                deserialize(json!({"kind": "login", "value": null})),
                Vec::new(),
            )
            .unwrap();
        assert!(queue
            .save_website_setting(
                "youtube.com",
                deserialize(
                    json!({"kind": "network", "value": {"mode": "proxy", "url": "invalid"}})
                ),
                Vec::new(),
            )
            .is_err());
        drop(queue);

        let mut expected = to_value(&initial).unwrap();
        expected["connection"]["siteNetworks"] =
            json!({"youtube.com": {"mode": "direct"}, "example.test:443": {"mode": "direct"}});
        expected["connection"]["siteLogins"] =
            json!({"bilibili.com": {"mode": "browser", "browser": "chrome"}});
        let reopened = Queue::open(&temp.path().join("queue.sqlite3"), initial, tools).unwrap();
        assert_eq!(to_value(reopened.settings()).unwrap(), expected);
    }

    #[test]
    fn website_recovery_requeues_only_reviewed_failures_that_still_match() {
        use crate::connection::{SiteLogin, WebsiteSetting};

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let initial = queue.settings();
        let tools = queue.tools.clone();
        let urls = [
            "https://www.youtube.com/watch?v=anchor",
            "https://youtu.be/peer",
            "https://www.youtube-nocookie.com/embed/changed",
            "https://youtube.com/watch?v=network",
            "https://youtube.com/watch?v=limited",
            "https://youtube.com.example.test/watch?v=foreign",
            "https://youtube.com/watch?v=saved",
        ];
        queue
            .enqueue(
                urls.iter()
                    .enumerate()
                    .map(|(index, url)| MediaItem {
                        url: (*url).into(),
                        ..media(index as u8)
                    })
                    .collect(),
                options(Mode::Video),
            )
            .unwrap();
        let schedule = now_seconds() + 600;
        let (ids, until, batch, partial) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut snapshot = runtime.snapshot.clone();
            let messages = [
                "Sign in to confirm your account",
                "could not copy Chrome cookie database",
                "Sign in to confirm your account",
                "ProxyError: connection failed",
                "HTTP Error 429: Too Many Requests",
                "Sign in to confirm your account",
                "Sign in to confirm your account",
            ];
            for (task, error) in snapshot.tasks.iter_mut().zip(messages) {
                task.status = Status::Failed;
                task.diagnostics = Some(DiagnosticTrace::legacy(error));
                task.error = Some(error.into());
            }
            snapshot.tasks[1].scheduled_at = Some(schedule);
            snapshot.tasks[6].output_path = Some(root.path().join("finished.mp4").to_string_lossy().into());
            let batch = snapshot.tasks[1].batch_id.clone();
            let staging = staging_dir(&snapshot.tasks[1]);
            fs::create_dir_all(&staging).unwrap();
            let partial = staging.join("incomplete.mp4.part");
            fs::write(&partial, b"partial bytes").unwrap();
            let until = site_limits::record(&mut snapshot.site_limits, "youtube.com", now_seconds());
            let ids = snapshot.tasks.iter().map(|task| task.id.clone()).collect::<Vec<_>>();
            runtime.commit(snapshot).unwrap();
            (ids, until, batch, partial)
        };
        let related = queue.website_retry_tasks(&ids[0], WebsiteRecovery::Login);
        assert_eq!(
            related.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
            [ids[1].as_str(), ids[2].as_str()]
        );
        assert!(queue.website_retry_tasks(&ids[0], WebsiteRecovery::Network).is_empty());
        let invalid = queue.save_website_setting(
            "youtube.com",
            WebsiteSetting::Login {
                value: Some(SiteLogin::File { path: "relative.txt".into() }),
            },
            ids.clone(),
        );
        assert!(invalid.is_err());
        assert!(queue.settings().connection.site_logins.is_empty());
        assert!(queue.snapshot().tasks.iter().all(|task| task.status == Status::Failed));
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut snapshot = runtime.snapshot.clone();
            snapshot.tasks[2].status = Status::Paused;
            runtime.commit(snapshot).unwrap();
        }
        let result = queue
            .save_website_setting(
                "https://youtu.be/anchor",
                WebsiteSetting::Login { value: Some(SiteLogin::Anonymous) },
                ids,
            )
            .unwrap();
        assert_eq!((result.applied, result.skipped), (2, 5));
        drop(queue);
        let reopened = Queue::open(&root.path().join("queue.sqlite3"), initial, tools).unwrap();
        let snapshot = reopened.snapshot();
        assert_eq!(
            snapshot.tasks.iter().map(|task| task.status).collect::<Vec<_>>(),
            [Status::Waiting, Status::Waiting, Status::Paused, Status::Failed, Status::Failed, Status::Failed, Status::Failed],
        );
        assert_eq!(snapshot.tasks[1].scheduled_at, Some(schedule));
        assert_eq!(snapshot.tasks[1].batch_id, batch);
        assert_eq!(site_limits::deadline(&snapshot.site_limits, &snapshot.tasks[0]), Some(until));
        assert!(matches!(snapshot.settings.connection.site_logins.get("youtube.com"), Some(SiteLogin::Anonymous)));
        assert_eq!(fs::read(partial).unwrap(), b"partial bytes");
    }

    #[test]
    fn removes_only_confirmed_parked_drafts_and_preserves_queue_outputs() {
        use serde_json::to_value;

        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let tools = queue.tools.clone();
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let mut snapshot = queue.snapshot();
        let task = &mut snapshot.tasks[0];
        let folder = published_dir(task);
        fs::create_dir_all(&folder).unwrap();
        let output = folder.join("课程.mp4");
        fs::write(&output, b"saved media").unwrap();
        task.status = Status::Done;
        task.output_path = Some(folder.to_string_lossy().into_owned());
        task.media_files = vec!["课程.mp4".into()];
        queue.state.lock().unwrap().commit(snapshot).unwrap();

        let mut ids = Vec::new();
        for title in ["素材一", "素材二", "素材三"] {
            let payload = json!({"version": 2, "items": [{"title": title}]}).to_string();
            let moved = to_value(queue.switch_download_draft(None, Some(&payload)).unwrap()).unwrap();
            ids.push(moved["parked"][0]["id"].as_i64().unwrap());
        }
        let active = r#"{"version":2,"items":[{"title":"当前批次"}]}"#;
        queue.store_download_draft(Some(active)).unwrap();
        assert!(queue.remove_parked_download_drafts(&[ids[0], 0]).is_err());
        assert_eq!(queue.parked_download_drafts().unwrap().len(), 3);
        let result = queue.remove_parked_download_drafts(&[ids[0], ids[2], ids[2]]).unwrap();
        let result = to_value(result).unwrap();
        assert_eq!(result["removed"], 2);
        assert_eq!(result["parked"][0]["id"], ids[1]);
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.read_download_draft().unwrap().as_deref(), Some(active));
        assert_eq!(to_value(queue.parked_download_drafts().unwrap()).unwrap(), result["parked"]);
        let history = queue.snapshot().tasks;
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].status, Status::Done);
        assert_eq!(crate::output_inventory::playback_file(&history[0]).unwrap(), Some(output.clone()));
        assert_eq!(fs::read(output).unwrap(), b"saved media");
    }

    #[test]
    fn switching_inbox_drafts_preserves_payloads_across_reopen() {
        use serde_json::to_value;

        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let tools = queue.tools.clone();
        let first = json!({
            "version": 2,
            "items": [{"title": "第一批素材"}, {"title": "需要保留的素材"}],
            "editor": {"unchecked": ["needs-review"], "schedule": "01:00"},
            "failures": [{"position": 3, "scheduledRetryAt": 2100000000}],
            "inboxIds": [4, 18, 22],
            "playlists": [{"title": "课程合集", "nextStart": 101}],
        }).to_string();
        queue.store_download_draft(Some(r#"{"version":1}"#)).unwrap();
        let parked = to_value(queue.switch_download_draft(None, Some(&first)).unwrap()).unwrap();
        assert!(parked["active"].is_null());
        assert_eq!(queue.read_download_draft().unwrap(), None);
        assert_eq!(parked["parked"][0]["title"], "课程合集");
        assert_eq!(parked["parked"][0]["items"], 2);
        assert_eq!(parked["parked"][0]["playlists"], 1);
        assert_eq!(parked["parked"][0]["failures"], 1);
        let first_id = parked["parked"][0]["id"].as_i64().unwrap();
        let second = json!({"version": 2, "items": [{"title": "第二批素材"}]}).to_string();
        queue.store_download_draft(Some(&second)).unwrap();
        assert!(queue.switch_download_draft(Some(first_id + 10), None).is_err());
        assert_eq!(queue.read_download_draft().unwrap().as_deref(), Some(second.as_str()));
        assert_eq!(to_value(queue.parked_download_drafts().unwrap()).unwrap(), parked["parked"]);
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        let switched = to_value(queue.switch_download_draft(Some(first_id), None).unwrap()).unwrap();
        assert_eq!(switched["active"], first);
        assert_eq!(queue.read_download_draft().unwrap().as_deref(), Some(first.as_str()));
        assert_eq!(switched["parked"][0]["title"], "第二批素材");
        assert!(queue.snapshot().tasks.is_empty());
        let second_id = switched["parked"][0]["id"].as_i64().unwrap();
        let switched = to_value(queue.switch_download_draft(Some(second_id), None).unwrap()).unwrap();
        assert_eq!(switched["active"], second);
        assert_eq!(switched["parked"][0]["title"], "课程合集");
    }

    #[test]
    fn download_draft_reopens_and_clears_without_creating_queue_tasks() {
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let tools = queue.tools.clone();
        assert_eq!(queue.read_download_draft().unwrap(), None);
        queue
            .store_download_draft(Some(r#"{"version":1}"#))
            .unwrap();
        let latest = r#"{"version":1,"title":"继续下载"}"#;
        queue.store_download_draft(Some(latest)).unwrap();
        assert!(queue
            .store_download_draft(Some(&"x".repeat(16 * 1024 * 1024 + 1)))
            .is_err());
        drop(queue);

        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        assert_eq!(
            queue.read_download_draft().unwrap().as_deref(),
            Some(latest)
        );
        assert!(queue.snapshot().tasks.is_empty());
        queue.store_download_draft(None).unwrap();
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.read_download_draft().unwrap(), None);
    }

    #[test]
    fn douyin_guest_playback_survives_queue_compaction_and_task_export() {
        let mut item = media(1);
        item.url = "https://www.douyin.com/video/7687104957715156287".into();
        item.douyin_guest_playback = true;
        let task = new_task(
            item,
            DownloadOptions::default(),
            PathBuf::from("downloads"),
            &mut Reservations::default(),
        )
        .unwrap();
        assert!(task.item.douyin_guest_playback);
        let persisted: Task = serde_json::from_value(serde_json::to_value(&task).unwrap()).unwrap();
        assert!(persisted.item.douyin_guest_playback);
        let recipe = crate::task_file::TaskRecipe::from(&persisted);
        assert!(recipe.into_item_and_options().0.douyin_guest_playback);
    }

    pub(super) fn media(number: u8) -> MediaItem {
        MediaItem {
            url: format!("https://example.com/video/{number}"),
            title: format!("Episode {number}"),
            source: "Example Source".into(),
            author: Some("A/B".into()),
            source_description: None,
            creator: None,
            media_id: None,
            archive_keys: Vec::new(),
            source_index: None,
            playlist_title: None,
            duration: Some(30.0),
            published_on: None,
            view_count: None,
            like_count: None,
            comment_count: None,
            license: None,
            availability: None,
            thumbnail: None,
            thumbnail_alternatives: Vec::new(),
            heights: vec![720],
            source_resolution: None,
            orientation: None,
            subtitles: Vec::new(),
            source_subtitle_match: None,
            is_flat: true,
            replay_chat: None,
            douyin_guest_playback: false,
            formats: Vec::new(),
            chapters: Vec::new(),
            link_times: Vec::new(),
            live_status: None,
            scheduled_live_at: None,
            playlist_index: None,
        }
    }

    #[test]
    fn fresh_retry_preserves_identity_and_archive_clears_only_the_old_stage() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let destination = temp.path().join("chosen");
        fs::create_dir(&destination).unwrap();
        let scheduled = now_seconds() + 3600;
        let mut recipe = options(Mode::Video);
        recipe.advanced.task_folder_style = Some(crate::advanced::TaskFolderStyle::Title);
        queue
            .enqueue_items(
                vec![media(1), media(2)],
                recipe,
                Some(&destination),
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let original = {
            let mut rt = queue.state.lock().unwrap();
            let mut next = rt.snapshot.clone();
            let task = &mut next.tasks[0];
            task.status = Status::Failed;
            task.progress = Some(42.0);
            task.error = Some("媒体暂存损坏".into());
            task.ignore_archive = true;
            task.rate_limit_retry_used = true;
            task.media_files.push("unusable.mp4".into());
            let original = task.clone();
            rt.commit(next).unwrap();
            archive::stage(&mut rt.db, &original.id, &["example incomplete".into()]).unwrap();
            original
        };
        let stage = staging_dir(&original);
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("broken.mp4.part"), b"corrupt prefix").unwrap();
        let other = queue.snapshot().tasks[1].clone();
        let other_stage = staging_dir(&other);
        fs::create_dir_all(&other_stage).unwrap();
        fs::write(other_stage.join("keep.mp4.part"), b"other task").unwrap();

        queue.action(&original.id, "restart_from_start").unwrap();
        let database = temp.path().join("queue.sqlite3");
        let settings = queue.settings();
        let tools = queue.tools.clone();
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        let tasks = queue.snapshot().tasks;
        let restarted = &tasks[0];
        assert_eq!(restarted.id, original.id);
        assert_eq!(tasks[1].id, other.id);
        assert_eq!(restarted.batch_id, original.batch_id);
        assert_eq!(restarted.scheduled_at, original.scheduled_at);
        assert_eq!(restarted.destination, original.destination);
        assert_eq!(published_dir(restarted), published_dir(&original));
        assert_eq!(
            serde_json::to_value(&restarted.options).unwrap(),
            serde_json::to_value(&original.options).unwrap()
        );
        assert!(restarted.ignore_archive);
        assert!(!restarted.rate_limit_retry_used);
        assert_eq!(restarted.status, Status::Waiting);
        assert_eq!(restarted.progress, None);
        assert!(restarted.media_files.is_empty());
        assert!(restarted.error.is_none());
        assert_ne!(staging_dir(restarted), stage);
        assert!(!stage.exists());
        assert_eq!(
            fs::read(other_stage.join("keep.mp4.part")).unwrap(),
            b"other task"
        );
        {
            let mut rt = queue.state.lock().unwrap();
            let mut next = rt.snapshot.clone();
            next.tasks[1].status = Status::Paused;
            next.tasks[1].publish_pending = true;
            rt.commit_archive(next, &[(&original.id, true)]).unwrap();
        }
        assert_eq!(queue.archive_info().unwrap().count, 0);
        assert!(queue.action(&original.id, "restart_from_start").is_err());
        assert!(queue.action(&other.id, "restart_from_start").is_err());
        assert!(other_stage.join("keep.mp4.part").is_file());
    }

    #[test]
    fn selected_restart_resets_only_eligible_stages_and_preserves_batch_and_merge() {
        use serde_json::to_value;

        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let scheduled = now_seconds() + 3600;
        queue
            .enqueue_items(
                (1..=8).map(media).collect(),
                options(Mode::Video),
                None,
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    merge: Some(BatchMergeRequest {
                        title: Some("合集".into()),
                        mode: crate::history_merge::MergeMode::Copy,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        let (before, targets) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let statuses = [
                Status::Failed,
                Status::Paused,
                Status::Waiting,
                Status::Paused,
                Status::Failed,
                Status::Paused,
                Status::Paused,
                Status::Failed,
                Status::Failed,
            ];
            assert_eq!(next.tasks.len(), statuses.len());
            for (task, status) in next.tasks.iter_mut().zip(statuses) {
                task.status = status;
                task.progress = Some(32.0);
                let stage = staging_dir(task);
                fs::create_dir_all(&stage).unwrap();
                fs::write(stage.join("media.mp4.part"), task.id.as_bytes()).unwrap();
                archive::stage(&mut runtime.db, &task.id, &[format!("test {}", task.id)]).unwrap();
            }
            next.tasks[3].publish_pending = true;
            let recovered_task = &next.tasks[4];
            let recovered = published_dir(recovered_task);
            fs::create_dir_all(&recovered).unwrap();
            output_folders::mark_owned(recovered_task, &recovered).unwrap();
            fs::write(recovered.join("finished.mp4"), b"already saved").unwrap();
            runtime.workers.insert(
                next.tasks[5].id.clone(),
                Worker {
                    cancel: watch::channel(false).0,
                    finish_recording: watch::channel(false).0,
                    trace: TraceBuilder::default(),
                    site: None,
                    recovery_deadline: None,
                    network_failure: None,
                    next_live_check_at: None,
                },
            );
            runtime.moving_tasks.insert(next.tasks[6].id.clone());
            let mut targets: Vec<_> = next
                .tasks
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 7)
                .map(|(_, task)| task.id.clone())
                .collect();
            targets.extend([next.tasks[0].id.clone(), "removed".into()]);
            let before = next.tasks.clone();
            runtime.commit(next).unwrap();
            (before, targets)
        };
        let result = queue
            .apply_selection(
                &targets,
                serde_json::from_value(json!({"kind": "restartFromStart"})).unwrap(),
            )
            .unwrap();
        assert_eq!((result.applied, result.skipped), (2, 7));
        let updated = queue.snapshot();
        {
            let mut runtime = queue.state.lock().unwrap();
            for (index, (old, new)) in before.iter().zip(&updated.tasks).enumerate() {
                assert_eq!(old.id, new.id);
                let pending: i64 = runtime
                    .db
                    .query_row(
                        "SELECT count(*) FROM pending_download_archive WHERE task_id = ?1",
                        [&old.id],
                        |row| row.get(0),
                    )
                    .unwrap();
                let stage = staging_dir(old);
                if index < 2 {
                    assert_eq!(pending, 0);
                    assert_eq!(new.status, Status::Waiting);
                    assert_eq!(new.progress, None);
                    assert_eq!(new.destination, old.destination);
                    assert_eq!(new.scheduled_at, old.scheduled_at);
                    assert_eq!(new.batch_id, old.batch_id);
                    assert_eq!(
                        to_value(&new.options).unwrap(),
                        to_value(&old.options).unwrap()
                    );
                    assert_ne!(staging_dir(new), stage);
                    assert!(!stage.exists());
                } else {
                    assert_eq!(pending, 1);
                    assert_eq!(to_value(new).unwrap(), to_value(old).unwrap());
                    assert_eq!(
                        fs::read(stage.join("media.mp4.part")).unwrap(),
                        old.id.as_bytes()
                    );
                }
            }
            runtime.workers.clear();
            runtime.moving_tasks.clear();
        }
        assert_eq!(
            fs::read(published_dir(&before[4]).join("finished.mp4")).unwrap(),
            b"already saved"
        );
        drop(queue);
        let reopened = paused_queue(temp.path()).snapshot();
        for (saved, expected) in reopened.tasks.iter().zip(&updated.tasks).take(2) {
            assert_eq!(to_value(saved).unwrap(), to_value(expected).unwrap());
        }
        assert_eq!(
            reopened.tasks[8].batch_merge.as_ref().unwrap().inputs,
            before[8].batch_merge.as_ref().unwrap().inputs
        );
    }

    #[test]
    fn task_folder_preview_reserves_numbered_names_in_queue_order() {
        use crate::advanced::TaskFolderStyle;

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let directory = root.path().join("Downloads");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("003 - 课程_第一课"), "已有文件").unwrap();
        let items = [1, 2].map(|number| MediaItem {
            title: "课程/第一课".into(),
            source_index: Some(3),
            playlist_index: Some(4),
            ..media(number)
        });
        let mut recipe = options(Mode::Video);
        recipe.advanced.task_folder_style = Some(TaskFolderStyle::IndexTitle);
        let batch = || BatchOptions {
            merge: Some(BatchMergeRequest {
                title: Some("003 - 课程_第一课".into()),
                mode: crate::history_merge::MergeMode::Copy,
            }),
            ..Default::default()
        };
        let preview = queue
            .preview_items(items.to_vec(), recipe.clone(), None, None, batch())
            .unwrap();
        let preview = serde_json::to_value(preview).unwrap();
        assert_eq!(preview["rows"][0]["folderName"], "003 - 课程_第一课 (2)");
        assert_eq!(preview["rows"][1]["folderName"], "003 - 课程_第一课 (3)");
        assert_eq!(preview["batchMerge"]["folderName"], "003 - 课程_第一课 (4)");
        let remaining = queue
            .preview_enqueue(vec![items[1].clone()], recipe.clone(), None, None)
            .unwrap();
        assert_eq!(
            remaining.rows[0].folder_name.as_deref(),
            Some("003 - 课程_第一课 (2)")
        );
        queue
            .enqueue_items(items.into(), recipe, None, None, false, batch())
            .unwrap();
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.len(), 3);
        for (index, task) in snapshot.tasks.iter().enumerate() {
            assert_eq!(
                task.folder_name.as_deref(),
                Some(format!("003 - 课程_第一课 ({})", index + 2).as_str())
            );
            assert!(!published_dir(task).exists());
        }
        let task = &snapshot.tasks[0];
        let portable = crate::task_file::TaskRecipe::from(task);
        assert_eq!(
            portable
                .into_item_and_options()
                .1
                .advanced
                .task_folder_style,
            Some(TaskFolderStyle::IndexTitle)
        );
        assert_eq!(
            fs::read_to_string(directory.join("003 - 课程_第一课")).unwrap(),
            "已有文件"
        );
    }

    #[test]
    fn named_task_folders_preserve_existing_media_and_recover_the_saved_output() {
        use crate::advanced::TaskFolderStyle;

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let mut recipe = options(Mode::Video);
        recipe.advanced.task_folder_style = Some(TaskFolderStyle::Title);
        let items = [1, 2].map(|number| MediaItem {
            title: "课程".into(),
            ..media(number)
        });
        queue.enqueue(items.into(), recipe).unwrap();
        let snapshot = queue.snapshot();
        let task = &snapshot.tasks[0];
        let foreign = published_dir(task);
        fs::create_dir_all(&foreign).unwrap();
        fs::write(foreign.join("episode.mp4"), b"existing media").unwrap();
        let stage = staging_dir(task);
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("episode.mp4"), b"downloaded media").unwrap();
        let empty = Path::new(&task.destination).join("已有空文件夹");
        fs::create_dir(&empty).unwrap();
        assert!(output_folders::rename_exclusive(&stage, &empty).is_err());
        assert!(empty.is_dir() && stage.join("episode.mp4").is_file());
        drop(queue);

        let queue = paused_queue(root.path());
        assert_eq!(queue.snapshot().tasks[0].status, Status::Waiting);
        let output = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let path = publish_in_queue(&mut runtime, &mut next, 0).unwrap();
            assert_eq!(next.tasks[0].folder_name.as_deref(), Some("课程 (3)"));
            assert!(!stage.exists());
            path
        };
        assert_eq!(fs::read(&output).unwrap(), b"downloaded media");
        assert_eq!(
            fs::read(foreign.join("episode.mp4")).unwrap(),
            b"existing media"
        );
        drop(queue);

        let queue = paused_queue(root.path());
        let done = queue.finished_task(&task.id).unwrap();
        assert_eq!(queue.output_path(&task.id).unwrap(), output);
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(&done).unwrap()).unwrap();
        assert_eq!(inventory["files"].as_array().unwrap().len(), 1);
        assert_eq!(inventory["files"][0]["name"], "episode.mp4");
        let published = published_dir(&done);
        fs::rename(&published, published.with_file_name("移出的成品")).unwrap();
        fs::create_dir(&published).unwrap();
        fs::write(&output, b"different media").unwrap();
        assert!(queue.output_path(&task.id).is_err());
        assert!(crate::output_inventory::inventory(&done).is_err());
    }

    #[test]
    fn revealing_an_existing_task_folder_detects_the_missing_main_file() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let (id, directory) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            let directory = published_dir(task);
            fs::create_dir_all(&directory).unwrap();
            fs::write(directory.join("成品.mp4"), b"media").unwrap();
            task.media_files = vec!["成品.mp4".into()];
            mark_completed(task, directory.clone(), &mut next.download_batches);
            let id = task.id.clone();
            runtime.commit(next).unwrap();
            (id, directory)
        };

        assert_eq!(
            queue.revealable_output_path(&id).unwrap(),
            Some(directory.clone())
        );
        fs::rename(
            directory.join("成品.mp4"),
            root.path().join("移动后的成品.mp4"),
        )
        .unwrap();
        assert!(directory.is_dir());
        assert_eq!(queue.revealable_output_path(&id).unwrap(), None);
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn relinks_moved_history_without_touching_files_and_rechecks_at_confirmation() {
        use crate::{advanced::TaskFolderStyle, history_relink, output_inventory};
        use std::process::Command;

        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("probe-cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let sample = root.path().join("sample.mp4");
        assert!(Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=black:size=80x64:rate=10:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=900:duration=1",
                "-c:v",
                "mpeg4",
                "-c:a",
                "aac",
            ])
            .arg(&sample)
            .status()
            .unwrap()
            .success());
        let media_bytes = fs::read(&sample).unwrap();
        let queue = paused_queue(root.path());
        let chapters = DownloadOptions {
            advanced: crate::advanced::AdvancedOptions {
                split_chapters: true,
                ..Default::default()
            },
            ..options(Mode::Video)
        };
        queue.enqueue(vec![media(1)], chapters.clone()).unwrap();
        let named = DownloadOptions {
            advanced: crate::advanced::AdvancedOptions {
                task_folder_style: Some(TaskFolderStyle::Title),
                ..Default::default()
            },
            ..options(Mode::Video)
        };
        queue.enqueue(vec![media(2)], named).unwrap();
        queue
            .enqueue(vec![media(3), media(4)], options(Mode::Video))
            .unwrap();
        let legacy = root.path().join("旧的单文件");
        fs::create_dir(&legacy).unwrap();
        let done = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for (index, task) in next.tasks.iter_mut().enumerate() {
                let folder = if index == 3 {
                    legacy.clone()
                } else {
                    published_dir(task)
                };
                fs::create_dir_all(&folder).unwrap();
                output_folders::mark_owned(task, &folder).unwrap();
                let output = folder.join("成品.mp4");
                fs::copy(&sample, &output).unwrap();
                if index == 0 {
                    let chapters = folder.join("章节");
                    fs::create_dir(&chapters).unwrap();
                    fs::copy(&sample, chapters.join("开场.mp4")).unwrap();
                    fs::write(
                        folder.join("成品.zh.srt"),
                        "1\n00:00:00,000 --> 00:00:00,500\n测试\n",
                    )
                    .unwrap();
                    task.media_files = vec!["成品.mp4".into()];
                    task.subtitle_files = vec!["成品.zh.srt".into()];
                }
                mark_completed(
                    task,
                    if index == 0 { folder } else { output },
                    &mut next.download_batches,
                );
            }
            let done = next.tasks.clone();
            runtime.commit(next).unwrap();
            done
        };
        let storage = root.path().join("外置盘");
        let project = storage.join("归档").join("采访");
        let other = storage.join("另一份");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&other).unwrap();
        let original_folder = published_dir(&done[0]);
        let moved_folder = project.join(original_folder.file_name().unwrap());
        let duplicate = other.join(original_folder.file_name().unwrap());
        fs::rename(&original_folder, &moved_folder).unwrap();
        fs::create_dir(&duplicate).unwrap();
        fs::copy(&sample, duplicate.join("成品.mp4")).unwrap();
        let named_folder = published_dir(&done[1]);
        let moved_named = project.join(named_folder.file_name().unwrap());
        fs::rename(&named_folder, &moved_named).unwrap();
        let lookalike = other.join(named_folder.file_name().unwrap());
        fs::create_dir(&lookalike).unwrap();
        fs::copy(&sample, lookalike.join("成品.mp4")).unwrap();
        let new_legacy = storage.join("重命名的文件夹");
        fs::create_dir(&new_legacy).unwrap();
        fs::rename(legacy.join("成品.mp4"), new_legacy.join("成品.mp4")).unwrap();
        fs::copy(&sample, new_legacy.join("另一段.mp4")).unwrap();

        let (preview, _) = history_relink::plan(done.clone(), &storage, false).unwrap();
        let preview = serde_json::to_value(preview).unwrap();
        assert_eq!(preview["rows"].as_array().unwrap().len(), 1);
        assert_eq!(preview["rows"][0]["id"], done[1].id);
        assert_eq!(preview["available"], 1);
        assert_eq!(preview["ambiguous"], 1);
        assert_eq!(preview["unmatched"], 1);
        fs::remove_file(duplicate.join("成品.mp4")).unwrap();

        let (_, changes) = history_relink::plan(done.clone(), &storage, false).unwrap();
        let hidden_named = project.join("该文件夹再次移动");
        fs::rename(&moved_named, &hidden_named).unwrap();
        let receipt = history_relink::confirm(
            &queue,
            changes,
            vec![done[0].id.clone(), done[1].id.clone()],
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(receipt).unwrap(),
            json!({"updated": 1, "skipped": 1})
        );
        assert!(queue.output_path(&done[1].id).is_err());

        for (index, folder) in [(1, &hidden_named), (3, &new_legacy)] {
            let (_, changes) =
                history_relink::plan(vec![done[index].clone()], folder, true).unwrap();
            assert_eq!(changes.len(), 1);
            let receipt =
                history_relink::confirm(&queue, changes, vec![done[index].id.clone()]).unwrap();
            assert_eq!(serde_json::to_value(receipt).unwrap()["updated"], 1);
        }
        drop(queue);
        let queue = paused_queue(root.path());
        let recovered = queue.finished_task(&done[0].id).unwrap();
        assert_eq!(recovered.completed_at, done[0].completed_at);
        assert_eq!(recovered.destination, done[0].destination);
        assert_eq!(queue.output_path(&recovered.id).unwrap(), moved_folder);
        assert_eq!(
            output_inventory::playback_file(&recovered)
                .unwrap()
                .unwrap(),
            moved_folder.join("成品.mp4")
        );
        assert_eq!(
            output_inventory::file(&recovered, "成品.zh.srt").unwrap(),
            moved_folder.join("成品.zh.srt")
        );
        let (chapter, _) = output_inventory::review_file(&recovered, "章节/开场.mp4").unwrap();
        let inspected =
            tauri::async_runtime::block_on(crate::history_merge::inspect_output(&chapter, ffprobe))
                .unwrap();
        assert_eq!(inspected.tracks.len(), 2);
        assert_eq!(fs::read(chapter).unwrap(), media_bytes);
        assert_eq!(
            queue
                .enqueue(vec![media(1)], chapters)
                .unwrap()
                .skipped
                .len(),
            1
        );
        let legacy = queue.finished_task(&done[3].id).unwrap();
        assert_eq!(
            output_inventory::playback_file(&legacy).unwrap().unwrap(),
            new_legacy.join("成品.mp4")
        );
        assert!(output_inventory::file(&legacy, "另一段.mp4").is_err());
        let named = queue.finished_task(&done[1].id).unwrap();
        assert_eq!(
            queue.output_path(&named.id).unwrap(),
            hidden_named.join("成品.mp4")
        );
        let named_output = output_inventory::file(&named, "成品.mp4").unwrap();
        assert_eq!(fs::read(named_output).unwrap(), media_bytes);

        let history = root.path().join("历史.json");
        crate::history_export::write_export(
            &history,
            crate::history_export::ExportFormat::Json,
            &queue.snapshot().tasks,
        )
        .unwrap();
        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(history).unwrap()).unwrap();
        let exported = manifest
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == recovered.id)
            .unwrap();
        assert_eq!(exported["outputState"], "present");
        assert_eq!(
            exported["outputPath"],
            moved_folder.to_string_lossy().as_ref()
        );
    }

    #[test]
    fn archived_media_is_committed_only_after_a_published_file_can_be_recovered() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let original = DownloadOptions {
            container: "original".into(),
            ..options(Mode::Video)
        };
        queue.enqueue(vec![media(1), media(2)], original).unwrap();
        let snapshot = queue.snapshot();
        let outputs: Vec<_> = snapshot.tasks.iter().map(published_dir).collect();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for (index, task) in next.tasks.iter_mut().enumerate() {
                let entry = format!("example media-{}", index + 1);
                archive::stage(&mut runtime.db, &task.id, &[entry]).unwrap();
                task.status = Status::Processing;
                task.media_files = vec!["episode.mkv".into()];
                task.skipped_fragments = index == 1;
            }
            runtime.commit(next).unwrap();
        }
        assert_eq!(queue.archive_info().unwrap().count, 0);
        for output in &outputs {
            fs::create_dir_all(output).unwrap();
            fs::write(output.join("episode.mkv"), b"test media").unwrap();
        }
        drop(queue);

        let queue = paused_queue(temp.path());
        assert_eq!(queue.archive_entries().unwrap(), vec!["example media-1"]);
        for (index, (task, output)) in queue.snapshot().tasks.iter().zip(outputs).enumerate() {
            assert_eq!(task.status, Status::Done);
            assert_eq!(task.skipped_fragments, index == 1);
            assert_eq!(
                queue.output_path(&task.id).unwrap(),
                output.join("episode.mkv")
            );
        }
    }

    #[test]
    fn success_cap_counts_recovered_outputs_and_guarded_manual_publishes_once() {
        use crate::size_limits::{SizeDirection, SizeResult, SizeScope};

        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let options = options(Mode::Video);
        assert!(queue
            .preview_items(
                vec![media(1), media(2)],
                options.clone(),
                None,
                None,
                BatchOptions {
                    success_limit: Some(0),
                    ..Default::default()
                }
            )
            .is_err());
        queue
            .enqueue_items(
                vec![media(1), media(2), media(3)],
                options,
                None,
                None,
                false,
                BatchOptions {
                    success_limit: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let snapshot = queue.snapshot();
        let batch = snapshot.tasks[0].batch_id.as_ref().unwrap();
        let recovered_output = published_dir(&snapshot.tasks[0]);
        let limited_output = staging_dir(&snapshot.tasks[1]);
        for path in [&recovered_output, &limited_output] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("episode.mp4"), b"test media").unwrap();
        }
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].status = Status::Processing;
            next.tasks[1].status = Status::Limited;
            next.tasks[1].skipped_fragments = true;
            archive::stage(
                &mut runtime.db,
                &next.tasks[1].id,
                &["example staged-with-missing-fragments".into()],
            )
            .unwrap();
            next.tasks[1].size_result = Some(SizeResult {
                scope: SizeScope::Output,
                direction: SizeDirection::Above,
                bytes: 10,
                limit_bytes: 5,
            });
            runtime.commit(next).unwrap();
        }
        drop(queue);
        let queue = paused_queue(temp.path());
        assert_eq!(queue.snapshot().tasks[0].status, Status::Done);
        assert_eq!(queue.snapshot().download_batches[batch].completed, 1);
        let limited = &snapshot.tasks[1].id;
        assert!(queue.action(limited, "retry_limited").is_err());
        assert!(limited_output.join("episode.mp4").is_file());
        queue.resume_download_batch(batch).unwrap();
        queue.action(limited, "retry_limited").unwrap();
        assert_eq!(queue.snapshot().tasks[1].status, Status::Done);
        assert!(queue.snapshot().tasks[1].skipped_fragments);
        assert!(queue.archive_entries().unwrap().is_empty());
        assert_eq!(queue.snapshot().download_batches[batch].completed, 1);
        drop(queue);
        assert_eq!(
            paused_queue(temp.path()).snapshot().download_batches[batch].completed,
            1
        );
    }

    #[test]
    fn multilevel_folders_match_every_planned_destination_and_survive_reopen() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let mut settings = queue.settings();
        settings.folder_by = FolderBy::Custom(vec![
            FolderPart::Named("待剪素材".into()),
            FolderPart::Source,
            FolderPart::Playlist,
            FolderPart::PublicationMonth,
        ]);
        let base = PathBuf::from(&settings.destination)
            .join("待剪素材")
            .join("Example Source");
        queue.save_settings(settings).unwrap();
        let mut course = media(1);
        course.playlist_title = Some("../课程/上篇".into());
        course.published_on = Some("2024-02-29".into());
        let mut unrelated = media(2);
        unrelated.published_on = Some("2026-02-30".into());
        let items = vec![course, unrelated];
        let recipe = options(Mode::Video);
        let plan = queue
            .preview_enqueue(items.clone(), recipe.clone(), None, None)
            .unwrap();
        assert_eq!(
            Path::new(&plan.rows[0].destination),
            base.join("_课程_上篇").join("2024-02")
        );
        assert_eq!(
            Path::new(&plan.rows[1].destination),
            base.join("未归入合集").join("未知月份")
        );
        assert!(!base.exists(), "preview must avoid creating folders");
        assert_eq!(
            queue.enqueue(items.clone(), recipe.clone()).unwrap().added,
            2
        );
        drop(queue);
        let queue = paused_queue(root.path());
        let stored = queue.snapshot();
        for (task, row) in stored.tasks.iter().zip(&plan.rows) {
            assert_eq!(task.destination, row.destination);
        }
        assert!(queue
            .preview_enqueue(items, recipe, None, None)
            .unwrap()
            .rows
            .iter()
            .all(|row| row.duplicate));
        for invalid in [
            vec![],
            vec![FolderPart::Source; 5],
            vec![FolderPart::Named("../其他".into())],
            vec![FolderPart::Named("CONOUT$".into())],
            vec![FolderPart::Named("音".repeat(41))],
        ] {
            let mut settings = queue.settings();
            settings.folder_by = FolderBy::Custom(invalid);
            assert!(queue.save_settings(settings).is_err());
        }
    }

    #[test]
    fn download_preview_uses_real_destinations_and_checks_duplicates_without_enqueuing() {
        let directory = tempfile::tempdir().unwrap();
        let queue = paused_queue(directory.path());
        let mut settings = queue.settings();
        settings.folder_by = FolderBy::Author;
        queue.save_settings(settings).unwrap();
        let duplicate = media(1);
        let mut ready = media(2);
        ready.author = Some("第二位作者".into());
        let recipe = options(Mode::Video);
        let initial = queue
            .enqueue(vec![duplicate.clone()], recipe.clone())
            .unwrap();
        let existing_task_id = queue.snapshot().tasks[0].id.clone();
        assert_eq!(initial.task_id.as_deref(), Some(existing_task_id.as_str()));
        assert!(initial.batch_id.is_none());
        queue.set_archive_skipping(true).unwrap();
        let input = vec![ready.clone(), duplicate.clone(), ready.clone()];
        let when = now_seconds() + 200;
        let before = serde_json::to_value(queue.snapshot()).unwrap();
        let preview = queue
            .preview_enqueue(input.clone(), recipe.clone(), None, Some(when))
            .unwrap();
        assert!(preview.checks_archive);
        assert_eq!(preview.rows.len(), 2);
        assert_eq!(preview.rows[0].title, ready.title);
        assert_eq!(preview.rows[1].title, duplicate.title);
        assert!(!preview.rows[0].duplicate && preview.rows[1].duplicate);
        assert!(Path::new(&preview.rows[0].destination).ends_with("第二位作者"));
        assert!(Path::new(&preview.rows[1].destination).ends_with("A_B"));
        assert!(!Path::new(&preview.rows[0].destination).exists());
        let receipts = serde_json::to_value(&preview).unwrap();
        assert!(receipts["rows"][0].get("existingTaskId").is_none());
        assert_eq!(receipts["rows"][1]["existingTaskId"], existing_task_id);
        assert_eq!(receipts["storage"][0]["path"], preview.rows[0].destination);
        assert_eq!(receipts["storage"][0]["kind"], "available");
        assert_eq!(
            receipts["storage"][0]["volume"],
            receipts["storage"][1]["volume"]
        );
        assert_eq!(before, serde_json::to_value(queue.snapshot()).unwrap());

        let override_dir = directory.path().join("手动目录");
        fs::create_dir(&override_dir).unwrap();
        let overridden = queue
            .preview_enqueue(input.clone(), recipe.clone(), Some(&override_dir), None)
            .unwrap();
        assert!(overridden
            .rows
            .iter()
            .all(|row| !row.duplicate && Path::new(&row.destination) == override_dir));
        fs::remove_dir(&override_dir).unwrap();
        let missing = queue
            .preview_enqueue(input.clone(), recipe.clone(), Some(&override_dir), None)
            .unwrap();
        let status = serde_json::to_value(missing).unwrap();
        assert_eq!(status["storage"][0]["kind"], "missing");
        assert!(queue
            .enqueue_to(input.clone(), recipe.clone(), &override_dir, false)
            .is_err());
        assert!(queue
            .preview_enqueue(
                input.clone(),
                recipe.clone(),
                Some(Path::new("relative")),
                None
            )
            .is_err());

        let enqueue = queue
            .enqueue_scheduled(input.clone(), recipe.clone(), None, when, false)
            .unwrap();
        assert_eq!(enqueue.added, 1);
        assert_eq!(enqueue.skipped[0].item.title, preview.rows[1].title);
        let report = serde_json::to_value(&enqueue).unwrap();
        assert_eq!(report["skipped"][0]["title"], preview.rows[1].title);
        assert_eq!(report["skipped"][0]["existingTaskId"], existing_task_id);
        let added = queue.snapshot().tasks.pop().unwrap();
        assert_eq!(report["taskId"], added.id);
        assert_eq!(report["batchId"].as_str(), added.batch_id.as_deref());
        assert!(added.batch_id.is_some());
        assert_eq!(added.scheduled_at, Some(when));
        assert_eq!(added.destination, preview.rows[0].destination);
        assert!(queue
            .preview_enqueue(input, recipe, None, None)
            .unwrap()
            .rows
            .iter()
            .all(|row| row.duplicate));
    }

    #[test]
    fn preview_and_queue_a_copy_preserve_the_original_task_and_archive() {
        use crate::advanced::TaskFolderStyle;

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let destination = root.path().join("交付素材");
        fs::create_dir(&destination).unwrap();
        let mut item = media(1);
        item.archive_keys = vec!["example media-1".into()];
        let mut recipe = options(Mode::Video);
        recipe.advanced.task_folder_style = Some(TaskFolderStyle::Title);
        queue
            .enqueue_to(vec![item.clone()], recipe.clone(), &destination, false)
            .unwrap();
        let original_path = published_dir(&queue.snapshot().tasks[0]).join("采访.mp4");
        fs::create_dir_all(original_path.parent().unwrap()).unwrap();
        fs::write(&original_path, b"original media").unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            task.status = Status::Done;
            task.output_path = Some(original_path.to_string_lossy().into_owned());
            task.media_files = vec!["采访.mp4".into()];
            runtime.commit(next).unwrap();
        }
        let archive_file = root.path().join("archive.txt");
        fs::write(&archive_file, "example media-1\n").unwrap();
        queue.import_archive(&archive_file).unwrap();
        queue.set_archive_skipping(true).unwrap();
        let before = serde_json::to_value(queue.snapshot()).unwrap();
        let ordinary = queue
            .preview_enqueue(vec![item.clone()], recipe.clone(), Some(&destination), None)
            .unwrap();
        assert!(ordinary.checks_archive);
        assert!(ordinary.rows[0].archived);
        let preview = queue
            .preview_copies(vec![item.clone()], recipe.clone(), Some(&destination), None)
            .unwrap();
        assert!(!preview.checks_archive);
        assert!(!preview.rows[0].archived && !preview.rows[0].duplicate);
        assert_eq!(before, serde_json::to_value(queue.snapshot()).unwrap());
        assert_eq!(
            queue
                .enqueue_to(vec![item], recipe, &destination, true)
                .unwrap()
                .added,
            1
        );
        drop(queue);
        let queue = paused_queue(root.path());
        let tasks = queue.snapshot().tasks;
        assert_eq!(tasks.len(), 2);
        assert_eq!(before["tasks"][0], serde_json::to_value(&tasks[0]).unwrap());
        assert_eq!(tasks[1].status, Status::Waiting);
        assert_ne!(tasks[1].folder_name, tasks[0].folder_name);
        assert_eq!(tasks[1].folder_name, preview.rows[0].folder_name);
        assert_eq!(tasks[1].destination, preview.rows[0].destination);
        assert!(tasks[1].ignore_archive);
        assert_eq!(queue.archive_entries().unwrap(), vec!["example media-1"]);
        assert_eq!(fs::read(original_path).unwrap(), b"original media");
    }

    #[test]
    fn history_playlist_preserves_chosen_local_files_and_order() {
        use crate::history_playlist as playlist;

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        let mut second = media(2);
        second.title = "录音\n客户".into();
        queue.enqueue(vec![media(1)], options(Mode::Pack)).unwrap();
        queue.enqueue(vec![second], options(Mode::Audio)).unwrap();
        let (ids, dirs) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let mut dirs = Vec::new();
            for (index, task) in next.tasks.iter_mut().enumerate() {
                let directory = published_dir(task);
                fs::create_dir_all(&directory).unwrap();
                if index == 0 {
                    task.media_files = vec![
                        "第 10 段 #.mp4".into(),
                        "第 2 段.mp4".into(),
                        "已移走.mp4".into(),
                    ];
                    task.audio_files = vec!["独立音轨.m4a".into()];
                    for name in ["第 10 段 #.mp4", "第 2 段.mp4", "独立音轨.m4a", "字幕.srt"]
                    {
                        fs::write(directory.join(name), name.as_bytes()).unwrap();
                    }
                    task.output_path = Some(directory.to_string_lossy().into_owned());
                } else {
                    let path = directory.join("录音.mp3");
                    fs::write(&path, b"audio").unwrap();
                    task.output_path = Some(path.to_string_lossy().into_owned());
                }
                task.status = Status::Done;
                dirs.push(directory);
            }
            let ids = next
                .tasks
                .iter()
                .map(|task| task.id.clone())
                .collect::<Vec<_>>();
            runtime.commit(next).unwrap();
            (ids, dirs)
        };
        let preview = json!(playlist::preview(&queue, ids).unwrap());
        let candidates = preview["files"].as_array().unwrap();
        assert_eq!(preview["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(
            candidates
                .iter()
                .map(|file| file["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["第 10 段 #.mp4", "第 2 段.mp4", "独立音轨.m4a", "录音.mp3"]
        );
        assert_eq!(candidates[2]["selectedByDefault"], false);
        assert_eq!(candidates[3]["selectedByDefault"], true);
        let selections: Vec<playlist::Selection> = [3, 1, 0]
            .into_iter()
            .map(|index| serde_json::from_value(candidates[index].clone()).unwrap())
            .collect();
        playlist::validate(&selections).unwrap();
        let (cancel, signal) = watch::channel(false);
        let relative = work.path().join("relative.m3u8");
        playlist::export(&queue, &selections[..2], &relative, true, &signal).unwrap();
        let text = fs::read_to_string(&relative).unwrap();
        assert_eq!(text.lines().next(), Some("#EXTM3U"));
        assert!(text.contains("#EXTINF:-1,录音 客户\n"));
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("./"))
                .map(|line| line.rsplit('/').next().unwrap())
                .collect::<Vec<_>>(),
            ["录音.mp3", "第 2 段.mp4"]
        );
        assert!(playlist::export(&queue, &selections, &relative, false, &signal).is_err());
        assert_eq!(fs::read_to_string(&relative).unwrap(), text);

        let absolute = work.path().join("absolute.m3u8");
        let special = playlist::export(&queue, &selections, &absolute, true, &signal).unwrap_err();
        assert!(special.contains("误读的字符"));
        assert!(!absolute.exists());
        playlist::export(&queue, &selections, &absolute, false, &signal).unwrap();
        let text = fs::read_to_string(&absolute).unwrap();
        assert_eq!(
            text.lines()
                .filter(|line| line.starts_with("file://"))
                .count(),
            3
        );
        assert!(text.contains("%20%23.mp4"));
        let outside = dirs[1].join("outside.m3u8");
        assert!(playlist::export(&queue, &selections, &outside, true, &signal).is_err());
        assert!(!outside.exists());
        let aborted = work.path().join("aborted.m3u8");
        cancel.send_replace(true);
        assert!(playlist::export(&queue, &selections, &aborted, false, &signal).is_err());
        assert!(!aborted.exists());
        cancel.send_replace(false);
        fs::remove_file(dirs[0].join("第 2 段.mp4")).unwrap();
        assert!(playlist::export(&queue, &selections, &outside, false, &signal).is_err());
        assert!(!outside.exists());
    }

    #[test]
    fn attachment_recovery_tracks_the_original_playlist_task_and_rejects_changed_media() {
        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        fs::create_dir_all(queue.settings().destination).unwrap();
        let mut flat = media(1);
        flat.playlist_index = Some(4);
        let mut known = flat.clone();
        known.playlist_index = Some(6);
        known.media_id = Some("original".into());
        queue
            .enqueue(vec![flat.clone(), known.clone()], options(Mode::Video))
            .unwrap();
        let sources = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let sources = next.tasks.iter_mut()
                .map(|task| {
                    task.status = Status::Done;
                    task.missing_attachments = vec![crate::model::MissingAttachment::Cover];
                    task.id.clone()
                })
                .collect::<Vec<_>>();
            runtime.commit(next).unwrap();
            sources
        };
        let recipe = DownloadOptions {
            mode: Mode::Pack,
            pack_video: false,
            pack_cover: true,
            pack_subtitles: false,
            pack_description: false,
            ..Default::default()
        };
        let mut changed = known;
        changed.media_id = Some("different-work".into());
        let error = queue
            .enqueue_attachment_recovery(&sources[1], changed, recipe.clone())
            .unwrap_err();
        assert!(error.contains("另一条作品"));

        queue.enqueue(vec![flat.clone()], recipe.clone()).unwrap();
        let mut refreshed = flat;
        refreshed.media_id = Some("newly-observed-id".into());
        let recovery_id = queue
            .enqueue_attachment_recovery(&sources[0], refreshed.clone(), recipe.clone())
            .unwrap()
            .task_id
            .unwrap();
        let duplicate = queue
            .enqueue_attachment_recovery(&sources[0], refreshed.clone(), recipe.clone())
            .unwrap();
        assert_eq!(duplicate.skipped[0].existing_task_id, recovery_id);
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.len(), 4);
        assert!(snapshot.tasks[2].attachment_recovery_sources.is_empty());
        assert_eq!(snapshot.tasks[3].attachment_recovery_sources, [sources[0].clone()]);
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        next.tasks[3].status = Status::Failed;
        runtime.commit(next).unwrap();
        drop(runtime);
        let edited = DownloadOptions { pack_description: true, ..recipe };
        let updated = queue
            .retry_edited_task(
                &recovery_id, RetryMedia::Refreshed(refreshed), edited, None, false, None,
            )
            .unwrap();
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks[3].id, updated);
        assert_eq!(snapshot.tasks[3].attachment_recovery_sources, [sources[0].clone()]);
    }

    #[test]
    fn attachment_recovery_status_tracks_available_files_and_remaining_languages_after_reopen() {
        use crate::model::{MissingAttachment, MissingSubtitleTrack, Subtitle};

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        fs::create_dir_all(queue.settings().destination).unwrap();
        let mut item = media(1);
        item.subtitles = ["en", "fr", "de"]
            .into_iter()
            .map(|language| Subtitle {
                id: language.into(),
                label: language.into(),
                automatic: false,
                formats: vec!["srt".into()],
            })
            .collect();
        queue
            .enqueue(vec![item.clone()], options(Mode::Video))
            .unwrap();
        let source_id = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            task.status = Status::Done;
            task.missing_attachments = vec![
                MissingAttachment::Subtitle,
                MissingAttachment::Cover,
                MissingAttachment::Description,
                MissingAttachment::EmbeddedSubtitles,
            ];
            task.missing_subtitle_tracks = ["en", "fr"]
                .into_iter()
                .map(|id| MissingSubtitleTrack {
                    id: id.into(),
                    automatic: Some(false),
                    file_only: false,
                })
                .collect();
            let id = task.id.clone();
            runtime.commit(next).unwrap();
            id
        };
        let add = |language: &str, cover, description| {
            queue
                .enqueue_attachment_recovery(
                    &source_id,
                    item.clone(),
                    DownloadOptions {
                        mode: Mode::Pack,
                        pack_video: false,
                        pack_subtitles: true,
                        pack_cover: cover,
                        pack_description: description,
                        subtitle_language: Some(language.into()),
                        ..Default::default()
                    },
                )
                .unwrap()
                .task_id
                .unwrap()
        };
        let finish = |id: &str, names: &[&str]| {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = next.tasks.iter_mut().find(|task| task.id == id).unwrap();
            let folder = published_dir(task);
            fs::create_dir_all(&folder).unwrap();
            for name in names {
                fs::write(folder.join(name), b"saved file").unwrap();
            }
            task.output_path = Some(folder.to_string_lossy().into_owned());
            task.status = Status::Done;
            runtime.commit(next).unwrap();
            folder
        };
        let english = add("en", true, false);
        let german = add("de", false, false);
        let french = add("fr", false, true);
        finish(&german, &["课程.de.srt"]);
        let unrelated = queue.attachment_recovery_status(&source_id).unwrap();
        assert!(unrelated.complete.is_empty());
        assert!(unrelated.files.is_empty());
        let english_dir = finish(&english, &["课程.en.srt", "课程.jpg"]);
        let partial = queue.attachment_recovery_status(&source_id).unwrap();
        assert_eq!(partial.complete, [MissingAttachment::Cover]);
        assert_eq!(partial.recovered_subtitle_tracks[0].id, "en");
        assert_eq!(partial.remaining_subtitle_tracks[0].id, "fr");
        let listed_files = |status: AttachmentRecoveryStatus| {
            serde_json::to_value(status).unwrap()["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| {
                    (
                        entry["taskId"].as_str().unwrap().to_owned(),
                        entry["file"]["name"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(
            listed_files(partial),
            [
                (english.clone(), "课程.en.srt".into()),
                (english.clone(), "课程.jpg".into()),
            ]
            .into()
        );
        finish(
            &french,
            &["课程.fr.srt", "课程补充.fr.srt", "课程.description"],
        );

        let settings = queue.settings();
        let tools = queue.tools.clone();
        drop(queue);
        let reopened = Queue::open(&work.path().join("queue.sqlite3"), settings, tools).unwrap();
        let done = reopened.attachment_recovery_status(&source_id).unwrap();
        assert_eq!(done.complete.len(), 3);
        assert!([
            MissingAttachment::Cover,
            MissingAttachment::Description,
            MissingAttachment::Subtitle
        ]
        .iter()
        .all(|kind| done.complete.contains(kind)));
        assert!(done.remaining_subtitle_tracks.is_empty());
        assert_eq!(
            listed_files(done),
            [
                (english.clone(), "课程.en.srt".into()),
                (english.clone(), "课程.jpg".into()),
                (french.clone(), "课程.fr.srt".into()),
                (french.clone(), "课程补充.fr.srt".into()),
                (french.clone(), "课程.description".into()),
            ]
            .into()
        );
        assert_eq!(
            reopened
                .finished_task(&source_id)
                .unwrap()
                .missing_attachments
                .len(),
            4
        );
        let english_task = reopened.finished_task(&english).unwrap();
        assert_eq!(
            crate::output_inventory::cover_file(&english_task, "课程.jpg").unwrap(),
            english_dir.join("课程.jpg")
        );
        assert!(crate::output_inventory::cover_file(&english_task, "课程.en.srt").is_err());
        let french_task = reopened.finished_task(&french).unwrap();
        assert!(matches!(
            crate::output_inventory::review_file(&french_task, "课程.description")
                .unwrap()
                .1,
            crate::output_inventory::ReviewKind::Description
        ));

        fs::remove_file(english_dir.join("课程.en.srt")).unwrap();
        fs::remove_file(english_dir.join("课程.jpg")).unwrap();
        let moved = reopened.attachment_recovery_status(&source_id).unwrap();
        assert_eq!(moved.complete, [MissingAttachment::Description]);
        assert_eq!(moved.remaining_subtitle_tracks[0].id, "en");
        assert_eq!(moved.recovered_subtitle_tracks[0].id, "fr");
        assert!(listed_files(moved).iter().all(|(id, _)| id == &french));
        assert!(crate::output_inventory::cover_file(&english_task, "课程.jpg").is_err());
    }

    #[test]
    fn a_chapter_list_does_not_count_as_a_subtitle_file() {
        use crate::{chapter_export::Format, model::MissingAttachment, output_inventory};

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        let mut recipe = options(Mode::Video);
        recipe.include_subtitles = true;
        recipe.subtitle_format = "srt".into();
        recipe.advanced.chapter_sidecar = Some(Format::Srt);
        queue.enqueue(vec![media(1)], recipe).unwrap();
        let snapshot = queue.snapshot();
        let task = &snapshot.tasks[0];
        let chapters = work.path().join(crate::chapter_export::sidecar_name(
            Format::Srt,
            task.options.advanced.ascii_filenames,
        ));
        let mut files = vec![chapters, work.path().join("视频.en.vtt")];
        assert_eq!(
            output_inventory::missing_file_attachments(task, &files, &[]),
            [MissingAttachment::Subtitle]
        );
        files.push(work.path().join("视频.en.srt"));
        assert!(output_inventory::missing_file_attachments(task, &files, &[]).is_empty());
    }

    #[test]
    fn delivery_keeps_verified_recovery_with_the_original_and_rechecks_its_owner() {
        use crate::{
            history_delivery as delivery,
            model::{MissingAttachment, MissingSubtitleTrack, Subtitle},
        };
        use std::io::Read;

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        fs::create_dir_all(queue.settings().destination).unwrap();
        let mut item = media(1);
        item.title = "课程".into();
        item.subtitles.extend(
            [("fr", "法语"), ("de", "德语")].map(|(id, label)| Subtitle {
                id: id.into(),
                label: label.into(),
                automatic: false,
                formats: vec!["srt".into()],
            }),
        );
        let batch = queue
            .enqueue(vec![item.clone(), media(2)], options(Mode::Video))
            .unwrap()
            .batch_id
            .unwrap();
        let ids = queue
            .snapshot()
            .tasks
            .iter()
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        let finish = |id: &str, files: &[(&str, &[u8])]| {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = next.tasks.iter_mut().find(|task| task.id == id).unwrap();
            let folder = published_dir(task);
            fs::create_dir_all(&folder).unwrap();
            for (name, bytes) in files {
                fs::write(folder.join(name), bytes).unwrap();
            }
            task.output_path = Some(folder.to_string_lossy().into_owned());
            task.status = Status::Done;
            runtime.commit(next).unwrap();
            folder
        };
        finish(
            &ids[0],
            &[("课程.mp4", b"video"), ("课程.fr.srt", b"earlier file")],
        );
        finish(
            &ids[1],
            &[("课程.mp4", b"other video"), ("课程.fr.srt", b"unrelated")],
        );
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].missing_attachments =
                vec![MissingAttachment::Subtitle, MissingAttachment::Description];
            next.tasks[0].missing_subtitle_tracks = ["fr", "de"]
                .map(|id| MissingSubtitleTrack {
                    id: id.into(),
                    automatic: Some(false),
                    file_only: false,
                })
                .into();
            runtime.commit(next).unwrap();
        }
        let recovery = queue
            .enqueue_attachment_recovery(
                &ids[0],
                item,
                DownloadOptions {
                    mode: Mode::Pack,
                    pack_video: false,
                    pack_subtitles: true,
                    pack_cover: false,
                    pack_description: true,
                    subtitle_tracks: ["fr", "de"]
                        .map(|id| crate::model::SubtitleChoice {
                            id: id.into(),
                            automatic: false,
                        })
                        .into(),
                    ..Default::default()
                },
            )
            .unwrap()
            .task_id
            .unwrap();
        let recovered_folder = finish(
            &recovery,
            &[
                ("课程.fr.srt", b"recovered file"),
                ("课程.de.srt", b"other subtitle language"),
                ("课程.description", b"description"),
            ],
        );
        let preview = json!(delivery::preview(&queue, vec![ids[0].clone()], Some(&batch)).unwrap());
        let files = preview["groups"][0]["files"].as_array().unwrap();
        assert_eq!(preview["groups"].as_array().unwrap().len(), 1);
        assert_eq!(files.len(), 5);
        let attachments = files
            .iter()
            .filter(|file| file["recoveryTaskId"] == recovery)
            .collect::<Vec<_>>();
        assert_eq!(attachments.len(), 3);
        assert!(attachments.iter().any(|file| file["name"] == "课程.fr.srt"));
        let both =
            json!(delivery::preview(&queue, vec![recovery.clone(), ids[0].clone()], None).unwrap());
        assert_eq!(both["groups"].as_array().unwrap().len(), 1);
        assert_eq!(both["groups"][0]["taskId"], ids[0]);

        let select = |entry: &Value, recovery_task_id: Option<&str>| -> delivery::Selection {
            serde_json::from_value(json!({
                "taskId": ids[0], "recoveryTaskId": recovery_task_id,
                "name": entry["name"], "bytes": entry["bytes"], "modifiedAt": entry["modifiedAt"],
            }))
            .unwrap()
        };
        let assembled = || {
            files
                .iter()
                .filter(|file| file["name"] != "课程.description" && file["name"] != "课程.de.srt")
                .map(|file| select(file, file["recoveryTaskId"].as_str()))
                .collect::<Vec<_>>()
        };
        let (_, cancel) = watch::channel(false);
        let scope_ids = vec![ids[0].clone()];
        let scope = || {
            Some(delivery::BatchScope {
                id: &batch,
                task_ids: Some(&scope_ids),
            })
        };
        let zip_path = work.path().join("交付.zip");
        let receipt = delivery::export(
            &queue,
            assembled(),
            &zip_path,
            false,
            scope(),
            cancel.clone(),
            |_| {},
        )
        .unwrap();
        let receipt = json!(receipt);
        assert_eq!(receipt["files"], 3);
        assert_eq!(receipt["recoveredTasks"], 1);
        assert_eq!(receipt["tasksWithUnresolvedAttachments"], 1);
        let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
        let names = archive
            .file_names()
            .map(|name| name.unwrap().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            names
                .iter()
                .filter(|name| name.starts_with("001 - 课程/"))
                .count(),
            3
        );
        assert!(!names
            .iter()
            .any(|name| name.ends_with(".description") || name.starts_with("002")));
        let mut subtitles = std::collections::BTreeSet::new();
        for name in names.iter().filter(|name| name.ends_with(".srt")) {
            let mut body = String::new();
            archive
                .by_name(name)
                .unwrap()
                .read_to_string(&mut body)
                .unwrap();
            subtitles.insert(body);
        }
        assert_eq!(
            subtitles,
            ["earlier file".to_owned(), "recovered file".to_owned()].into()
        );
        let mut manifest = String::new();
        archive
            .by_name("成品清单.csv")
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        assert!(manifest.contains("\"附件来源\""));
        assert_eq!(manifest.matches("\"补下载\"").count(), 1);
        let cell = |manifest: &str, heading: &str| {
            let mut lines = manifest.lines();
            let index = lines
                .next()
                .unwrap()
                .split(',')
                .position(|column| {
                    column.trim_start_matches('\u{feff}').trim_matches('"') == heading
                })
                .unwrap();
            lines
                .next()
                .unwrap()
                .split(',')
                .nth(index)
                .unwrap()
                .trim_matches('"')
                .to_owned()
        };
        assert_eq!(cell(&manifest, "保存时缺少"), "字幕文件（de、fr）、简介");
        assert_eq!(
            cell(&manifest, delivery::RECOVERED_ATTACHMENT_COLUMN),
            "字幕文件（fr）"
        );
        assert_eq!(
            cell(&manifest, delivery::UNRESOLVED_ATTACHMENT_COLUMN),
            "字幕文件（de）、简介"
        );
        let mut batch_manifest = String::new();
        archive
            .by_name("批次清单.csv")
            .unwrap()
            .read_to_string(&mut batch_manifest)
            .unwrap();
        assert_eq!(cell(&batch_manifest, "包内文件数"), "3");
        assert_eq!(
            cell(&batch_manifest, delivery::RECOVERED_ATTACHMENT_COLUMN),
            "字幕文件（fr）"
        );
        assert_eq!(
            cell(&batch_manifest, delivery::UNRESOLVED_ATTACHMENT_COLUMN),
            "字幕文件（de）、简介"
        );
        assert!(!batch_manifest.contains("Episode 2"));
        let verified = json!(delivery::verify(&zip_path, cancel.clone(), |_| {}).unwrap());
        assert_eq!(verified["issueCount"], 0);
        assert_eq!(
            verified["attachmentCoverage"],
            json!({
                "recoveredTasks": 1,
                "unresolvedTasks": 1,
                "unresolved": [{"folder": "001 - 课程", "missing": "字幕文件（de）、简介"}],
            })
        );

        let complete_file_set = || {
            files
                .iter()
                .map(|file| select(file, file["recoveryTaskId"].as_str()))
                .collect()
        };
        let export_with_notes = |name: &str, selections| {
            let path = work.path().join(name);
            let receipt = delivery::export(
                &queue,
                selections,
                &path,
                false,
                scope(),
                cancel.clone(),
                |_| {},
            )
            .unwrap();
            let mut zip = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
            let mut csv = String::new();
            zip.by_name("成品清单.csv")
                .unwrap()
                .read_to_string(&mut csv)
                .unwrap();
            (json!(receipt), csv)
        };
        let (complete, csv) = export_with_notes("齐全.zip", complete_file_set());
        assert_eq!(complete["recoveredTasks"], 1);
        assert!(complete.get("tasksWithUnresolvedAttachments").is_none());
        assert_eq!(
            cell(&csv, delivery::RECOVERED_ATTACHMENT_COLUMN),
            "字幕文件（de、fr）、简介"
        );
        assert!(cell(&csv, delivery::UNRESOLVED_ATTACHMENT_COLUMN).is_empty());

        let (main_only, csv) = export_with_notes(
            "仅视频.zip",
            vec![select(
                files
                    .iter()
                    .find(|file| file["name"] == "课程.mp4")
                    .unwrap(),
                None,
            )],
        );
        assert_eq!(main_only["tasksWithUnresolvedAttachments"], 1);
        assert!(main_only.get("recoveredTasks").is_none());
        assert!(cell(&csv, delivery::RECOVERED_ATTACHMENT_COLUMN).is_empty());
        assert_eq!(
            cell(&csv, delivery::UNRESOLVED_ATTACHMENT_COLUMN),
            "字幕文件（de、fr）、简介"
        );

        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0]
                .missing_attachments
                .push(MissingAttachment::EmbeddedSubtitles);
            runtime.commit(next).unwrap();
        }
        let (_, csv) = export_with_notes("独立字幕.zip", complete_file_set());
        assert_eq!(
            cell(&csv, delivery::RECOVERED_ATTACHMENT_COLUMN),
            "字幕文件（de、fr）、简介"
        );
        assert_eq!(
            cell(&csv, delivery::UNRESOLVED_ATTACHMENT_COLUMN),
            "内嵌字幕（de、fr）"
        );

        let recovered_subtitle = attachments
            .iter()
            .find(|file| file["name"] == "课程.fr.srt")
            .unwrap();
        let other_zip = work.path().join("无法交付.zip");
        let forged = select(recovered_subtitle, Some(&ids[1]));
        assert!(delivery::export(
            &queue,
            vec![forged],
            &other_zip,
            false,
            scope(),
            cancel.clone(),
            |_| {}
        )
        .unwrap_err()
        .contains("补下载文件已变化"));
        fs::remove_file(recovered_folder.join("课程.fr.srt")).unwrap();
        assert!(delivery::export(
            &queue,
            assembled(),
            &other_zip,
            false,
            scope(),
            cancel,
            |_| {}
        )
        .unwrap_err()
        .contains("请重新核对成品"));
        assert!(!other_zip.exists());
    }

    #[test]
    fn history_delivery_preserves_files_and_only_publishes_a_complete_zip() {
        use crate::history_delivery as delivery;
        use std::io::Read;

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        let mut first = media(1);
        first.title = "=中文采访".into();
        first.url = "https://example.test/first?token=private".into();
        let mut second = media(2);
        second.title = first.title.clone();
        second.url = "https://example.test/second".into();
        queue
            .enqueue(vec![first, second], options(Mode::Video))
            .unwrap();
        let video = vec![0x3c; 700_000];
        let subtitle = b"1\n00:00:00,000 --> 00:00:01,000\nTest\n";
        let (ids, dirs) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let mut dirs = Vec::new();
            for task in &mut next.tasks {
                assert_eq!(task.status, Status::Waiting);
                let directory = published_dir(task);
                fs::create_dir_all(&directory).unwrap();
                fs::write(directory.join("采访.mp4"), &video).unwrap();
                fs::write(directory.join("采访.zh.srt"), subtitle).unwrap();
                fs::write(directory.join("未完成.mp4.part"), b"partial").unwrap();
                task.output_path = Some(directory.join("采访.mp4").to_string_lossy().into_owned());
                task.media_files.push("采访.mp4".into());
                task.status = Status::Done;
                dirs.push(directory);
            }
            next.tasks[0].media_files.push("已移动.mp4".into());
            next.tasks[0].skipped_fragments = true;
            next.tasks[0].missing_attachments = vec![crate::model::MissingAttachment::Cover];
            let ids = next
                .tasks
                .iter()
                .map(|task| task.id.clone())
                .collect::<Vec<_>>();
            runtime.commit(next).unwrap();
            (ids, dirs)
        };
        let preview = json!(delivery::preview(&queue, ids.clone(), None).unwrap());
        assert_eq!(preview["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(preview["warnings"][0]["relink"]["id"], ids[0]);
        let groups = preview["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0]["skippedFragments"], true);
        assert!(groups[1].get("skippedFragments").is_none());
        assert_eq!(groups[0]["missingAttachments"], json!(["cover"]));
        assert!(groups[1].get("missingAttachments").is_none());
        assert!(groups
            .iter()
            .all(|group| group["files"].as_array().unwrap().len() == 2));
        assert!(!preview.to_string().contains("未完成.mp4.part"));
        let selection = || {
            groups
                .iter()
                .flat_map(|group| {
                    group["files"].as_array().unwrap().iter().map(|file| {
                        serde_json::from_value(
                            json!({ "taskId": group["taskId"], "name": file["name"],
                    "bytes": file["bytes"], "modifiedAt": file["modifiedAt"] }),
                        )
                        .unwrap()
                    })
                })
                .collect::<Vec<delivery::Selection>>()
        };
        let out = work.path().join("交付");
        fs::create_dir(&out).unwrap();
        let path = out.join("采访交付.zip");
        let (_cancel, signal) = watch::channel(false);
        let unavailable = work.path().join("未连接的文件夹");
        let error = delivery::export(
            &queue,
            selection(),
            &unavailable.join("采访交付.zip"),
            true,
            None,
            signal.clone(),
            |_| panic!("unavailable destination must fail before copying"),
        )
        .unwrap_err();
        assert!(error.contains("无法访问 ZIP 的保存文件夹"));
        assert!(!unavailable.exists());
        let last_progress = std::cell::RefCell::new(Value::Null);
        let receipt = json!(delivery::export(
            &queue,
            selection(),
            &path,
            true,
            None,
            signal.clone(),
            |progress| {
                last_progress.replace(json!(progress));
            }
        )
        .unwrap());
        assert_eq!(receipt["files"], 4);
        assert_eq!(
            last_progress.borrow()["copiedBytes"],
            (2 * (video.len() + subtitle.len())) as u64
        );
        let original_archive = fs::read(&path).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(&original_archive)).unwrap();
        assert_eq!(archive.len(), 6);
        for folder in ["001 - =中文采访", "002 - =中文采访"] {
            let mut entry = archive.by_name(&format!("{folder}/采访.mp4")).unwrap();
            assert_eq!(entry.compression(), zip::CompressionMethod::Stored);
            let mut copied = Vec::new();
            entry.read_to_end(&mut copied).unwrap();
            assert_eq!(copied, video);
            drop(entry);
            copied.clear();
            archive
                .by_name(&format!("{folder}/采访.zh.srt"))
                .unwrap()
                .read_to_end(&mut copied)
                .unwrap();
            assert_eq!(copied, subtitle);
        }
        let mut manifest = String::new();
        archive
            .by_name("成品清单.csv")
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        assert!(manifest.starts_with('\u{feff}'));
        assert!(manifest.contains("\"'=中文采访\""));
        assert!(manifest.contains("002 - =中文采访/采访.zh.srt"));
        assert!(manifest.contains("https://example.test/second"));
        assert!(manifest.contains("\"SHA-256\""));
        assert_eq!(manifest.matches("已跳过缺失分片").count(), 2);
        assert!(manifest.contains("\"保存时缺少\""));
        let mut rows = manifest.lines();
        let columns = rows.next().unwrap().split(',').collect::<Vec<_>>();
        let missing = columns
            .iter()
            .position(|column| *column == "\"保存时缺少\"")
            .unwrap();
        let unresolved = columns
            .iter()
            .position(|column| *column == "\"原缺项仍未交付\"")
            .unwrap();
        let missing_rows = rows
            .map(|row| row.split(',').collect::<Vec<_>>())
            .filter(|cells| cells[missing] == "\"封面文件\"")
            .collect::<Vec<_>>();
        assert_eq!(missing_rows.len(), 2);
        assert!(missing_rows
            .iter()
            .all(|cells| cells[unresolved] == "\"封面文件\""));
        assert_eq!(receipt["tasksWithUnresolvedAttachments"], 1);
        assert!(!manifest.contains("token=private"));
        assert!(!manifest.contains(work.path().to_str().unwrap()));
        let mut checksums = String::new();
        archive
            .by_name("SHA256SUMS.txt")
            .unwrap()
            .read_to_string(&mut checksums)
            .unwrap();
        assert_eq!(checksums.lines().count(), 5);
        assert!(checksums.contains("001 - =中文采访/采访.mp4"));
        let verified = json!(delivery::verify(&path, signal.clone(), |_| {}).unwrap());
        assert_eq!(verified["method"], "sha256");
        assert_eq!(verified["files"], 5);
        assert_eq!(verified["issueCount"], 0);
        assert_eq!(verified["sourceWarningFiles"], 2);
        assert!(delivery::export(
            &queue,
            selection(),
            &path,
            false,
            None,
            signal.clone(),
            |_| {}
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), original_archive);

        let cancelled = out.join("已取消.zip");
        let (cancel, cancel_signal) = watch::channel(false);
        assert!(delivery::export(
            &queue,
            selection(),
            &cancelled,
            false,
            None,
            cancel_signal,
            |progress| {
                if json!(progress)["completedFiles"] == 1 {
                    cancel.send_replace(true);
                }
            }
        )
        .is_err());
        assert!(!cancelled.exists());

        let changed = out.join("已变更.zip");
        fs::write(dirs[1].join("采访.zh.srt"), b"edited after preview").unwrap();
        assert!(
            delivery::export(&queue, selection(), &changed, false, None, signal, |_| {})
                .unwrap_err()
                .contains("发生变化")
        );
        assert!(!changed.exists());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        assert_eq!(fs::read(dirs[0].join("采访.mp4")).unwrap(), video);
        assert_eq!(fs::read(dirs[0].join("采访.zh.srt")).unwrap(), subtitle);

        let moved = work.path().join("移动后的成品");
        fs::rename(&dirs[1], &moved).unwrap();
        let missing = json!(delivery::preview(&queue, ids.clone(), None).unwrap());
        assert_eq!(missing["groups"].as_array().unwrap().len(), 1);
        assert_eq!(missing["warnings"][1]["relink"]["id"], ids[1]);
        let (_, changes) = crate::history_relink::plan(
            vec![queue.finished_task(&ids[1]).unwrap()],
            &moved,
            true,
        )
        .unwrap();
        let receipt = crate::history_relink::confirm(&queue, changes, vec![ids[1].clone()]).unwrap();
        assert_eq!(json!(receipt)["updated"], 1);
        let refreshed = json!(delivery::preview(&queue, ids.clone(), None).unwrap());
        assert_eq!(refreshed["groups"].as_array().unwrap().len(), 2);
        assert_eq!(refreshed["warnings"].as_array().unwrap().len(), 1);
        assert_eq!(refreshed["groups"][1]["taskId"], ids[1]);
        assert_eq!(
            fs::read(queue.output_path(&ids[1]).unwrap()).unwrap(),
            video
        );
        assert!(queue
            .snapshot()
            .tasks
            .iter()
            .all(|task| task.status == Status::Done));
    }

    #[test]
    fn batch_delivery_includes_the_status_and_file_count_of_each_batch_task() {
        use crate::history_delivery as delivery;
        use std::io::Read;

        let work = tempfile::tempdir().unwrap();
        let queue = paused_queue(work.path());
        let mut ready = media(1);
        ready.title = "第一节".into();
        ready.url = "https://example.test/episode?token=private".into();
        let mut failed = media(2);
        failed.title = "=待重试".into();
        failed.url = "https://example.test/pending".into();
        queue
            .enqueue(vec![ready, failed, media(3)], options(Mode::Video))
            .unwrap();
        queue.enqueue(vec![media(4)], options(Mode::Video)).unwrap();
        let (batch, lookup, filtered_ids, failed_id) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for slot in [0, 3] {
                let task = &mut next.tasks[slot];
                let directory = published_dir(task);
                fs::create_dir_all(&directory).unwrap();
                let path = directory.join("成品.mp4");
                fs::write(&path, format!("contents-{slot}")).unwrap();
                task.output_path = Some(path.to_string_lossy().into_owned());
                task.status = Status::Done;
            }
            next.tasks[1].status = Status::Failed;
            next.tasks[1].error = Some("原始诊断可能含私密信息".into());
            next.tasks[0].skipped_fragments = true;
            let batch = next.tasks[0].batch_id.clone().unwrap();
            let ids = vec![next.tasks[0].id.clone(), next.tasks[3].id.clone()];
            let filtered_ids = vec![next.tasks[2].id.clone(), next.tasks[0].id.clone()];
            let failed_id = next.tasks[1].id.clone();
            runtime.commit(next).unwrap();
            (batch, ids, filtered_ids, failed_id)
        };
        let preview = json!(delivery::preview(&queue, lookup.clone(), Some(&batch)).unwrap());
        assert_eq!(preview["groups"].as_array().unwrap().len(), 1);
        assert_eq!(preview["groups"][0]["skippedFragments"], true);
        assert_eq!(preview["warnings"].as_array().unwrap().len(), 1);
        assert!(preview["warnings"][0].get("relink").is_none());
        let selection = |preview: &Value| {
            preview["groups"]
                .as_array()
                .unwrap()
                .iter()
                .map(|group| {
                    let file = &group["files"][0];
                    serde_json::from_value(json!({
                        "taskId": group["taskId"], "name": file["name"],
                        "bytes": file["bytes"], "modifiedAt": file["modifiedAt"],
                    }))
                    .unwrap()
                })
                .collect()
        };
        let (_cancel, signal) = watch::channel(false);
        let other = json!(delivery::preview(&queue, lookup, None).unwrap());
        let full_batch = || delivery::BatchScope {
            id: &batch,
            task_ids: None,
        };
        let mixed = work.path().join("混合.zip");
        assert!(delivery::export(
            &queue,
            selection(&other),
            &mixed,
            false,
            Some(full_batch()),
            signal.clone(),
            |_| {}
        )
        .unwrap_err()
        .contains("重新核对此批"));
        assert!(!mixed.exists());
        let path = work.path().join("批次.zip");
        delivery::export(
            &queue,
            selection(&preview),
            &path,
            false,
            Some(full_batch()),
            signal.clone(),
            |_| {},
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(archive.len(), 4);
        let mut manifest = String::new();
        archive
            .by_name("批次清单.csv")
            .unwrap()
            .read_to_string(&mut manifest)
            .unwrap();
        assert!(manifest.starts_with('\u{feff}'));
        assert!(manifest.contains("\",\"1\",\"第一节\",\"完成\",\"Example Source\",\"1\""));
        assert!(manifest.contains("\",\"2\",\"'=待重试\",\"失败\",\"Example Source\",\"0\""));
        assert!(manifest.contains("\",\"3\",\"Episode 3\",\"待下载\",\"Example Source\",\"0\""));
        assert!(!manifest.contains("Episode 4"));
        assert!(!manifest.contains("https://"));
        assert!(!manifest.contains("原始诊断"));
        assert!(!manifest.contains(work.path().to_str().unwrap()));
        assert!(manifest.contains("\"分片下载提示\""));
        assert_eq!(manifest.matches("已跳过缺失分片").count(), 1);
        let verified = json!(delivery::verify(&path, signal.clone(), |_| {}).unwrap());
        assert_eq!(verified["method"], "sha256");
        assert_eq!(verified["files"], 3);
        assert_eq!(verified["issueCount"], 0);
        assert_eq!(verified["sourceWarningFiles"], 1);
        let result_csv = work.path().join("批次结果.csv");
        crate::batch_result::export(&queue.snapshot(), &batch, None, &result_csv).unwrap();
        let result_csv = fs::read_to_string(result_csv).unwrap();
        assert!(result_csv.contains("\"分片下载提示\""));
        assert_eq!(result_csv.matches("已跳过缺失分片").count(), 1);

        let filtered_path = work.path().join("筛选成品.zip");
        delivery::export(
            &queue,
            selection(&preview),
            &filtered_path,
            false,
            Some(delivery::BatchScope {
                id: &batch,
                task_ids: Some(&filtered_ids),
            }),
            signal.clone(),
            |_| {},
        )
        .unwrap();
        let mut filtered_zip = zip::ZipArchive::new(fs::File::open(&filtered_path).unwrap()).unwrap();
        assert_eq!(filtered_zip.len(), 4);
        let mut filtered_manifest = String::new();
        filtered_zip
            .by_name("批次清单.csv")
            .unwrap()
            .read_to_string(&mut filtered_manifest)
            .unwrap();
        assert_eq!(filtered_manifest.lines().count(), 3);
        assert!(filtered_manifest.contains("\",\"1\",\"第一节\",\"完成\",\"Example Source\",\"1\""));
        assert!(filtered_manifest
            .contains("\",\"3\",\"Episode 3\",\"待下载\",\"Example Source\",\"0\""));
        assert!(!filtered_manifest.contains("待重试"));
        assert!(!filtered_manifest.contains("Episode 4"));
        let verified = json!(delivery::verify(&filtered_path, signal.clone(), |_| {}).unwrap());
        assert_eq!(verified["issueCount"], 0);
        let mismatched_path = work.path().join("筛选范围外.zip");
        assert!(delivery::export(
            &queue,
            selection(&preview),
            &mismatched_path,
            false,
            Some(delivery::BatchScope {
                id: &batch,
                task_ids: Some(&[failed_id]),
            }),
            signal,
            |_| {},
        )
        .is_err());
        assert!(!mismatched_path.exists());
    }

    #[test]
    fn completed_output_inventory_finds_sidecars_and_handles_stale_and_legacy_locations() {
        use crate::output_inventory;

        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let mut task = queue.snapshot().tasks.remove(0);
        assert!(queue.finished_task(&task.id).is_err());
        let directory = published_dir(&task);
        fs::create_dir_all(&directory).unwrap();
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1716192000);
        for (name, content) in [
            ("课件.mp4", "video"),
            ("课件.zh-Hans.srt", "subtitle"),
            ("封面.webp", "cover"),
            ("课件.info.json", "{}"),
            ("课件.description", "简介"),
            ("unfinished.mp4.part", "unfinished"),
            (".DS_Store", "hidden"),
            ("empty.mp4", ""),
        ] {
            let path = directory.join(name);
            fs::write(&path, content).unwrap();
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
        }
        let primary = directory.join("课件.mp4");
        task.output_path = Some(primary.to_string_lossy().into_owned());
        task.status = Status::Done;
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0] = task;
            runtime.commit(next).unwrap();
        }
        drop(queue);
        let queue = paused_queue(temp.path());
        let id = &queue.snapshot().tasks[0].id;
        let mut task = queue.finished_task(id).unwrap();
        assert_eq!(
            output_inventory::playback_file(&task).unwrap(),
            Some(primary.clone())
        );
        let result = serde_json::to_value(output_inventory::inventory(&task).unwrap()).unwrap();
        assert_eq!(result["missingPrimary"], false);
        assert_eq!(
            result["files"],
            json!([
                { "name": "课件.mp4", "bytes": 5, "modifiedAt": 1716192000, "kind": "video", "primary": true, "review": "media" },
                { "name": "课件.zh-Hans.srt", "bytes": 8, "modifiedAt": 1716192000, "kind": "subtitle", "primary": false, "review": "subtitle" },
                { "name": "封面.webp", "bytes": 5, "modifiedAt": 1716192000, "kind": "cover", "primary": false },
                { "name": "课件.description", "bytes": 6, "modifiedAt": 1716192000, "kind": "details", "primary": false, "review": "description" },
                { "name": "课件.info.json", "bytes": 2, "modifiedAt": 1716192000, "kind": "details", "primary": false, "review": "source" }
            ])
        );
        assert_eq!(
            output_inventory::file(&task, "课件.zh-Hans.srt").unwrap(),
            directory.join("课件.zh-Hans.srt")
        );
        assert!(output_inventory::file(&task, "unfinished.mp4.part").is_err());
        assert!(output_inventory::file(&task, "../sibling.mp4").is_err());
        assert!(output_inventory::file(&task, "课件.mp4:secret").is_err());
        assert!(matches!(
            output_inventory::review_file(&task, "课件.mp4").unwrap().1,
            output_inventory::ReviewKind::Media
        ));
        assert!(matches!(
            output_inventory::review_file(&task, "课件.zh-Hans.srt")
                .unwrap()
                .1,
            output_inventory::ReviewKind::Subtitle
        ));
        assert!(output_inventory::review_file(&task, "../sibling.mp4").is_err());
        let (metadata, review) = output_inventory::review_file(&task, "课件.info.json").unwrap();
        assert!(matches!(review, output_inventory::ReviewKind::Source));
        assert!(output_inventory::source_preview(&metadata).is_ok());
        assert_eq!(
            crate::saved_comments_file(&task, "课件.info.json").unwrap().0,
            metadata
        );
        let (comment_media, comment_kind) = crate::saved_comments_file(&task, "课件.mp4").unwrap();
        assert_eq!(comment_media, primary);
        assert!(matches!(comment_kind, output_inventory::ReviewKind::Media));
        assert!(crate::saved_comments_file(&task, "../课件.info.json").is_err());
        assert!(crate::saved_comments_file(&task, "课件.zh-Hans.srt").is_err());
        let (description, review) =
            output_inventory::review_file(&task, "课件.description").unwrap();
        assert!(matches!(review, output_inventory::ReviewKind::Description));
        assert!(matches!(
            output_inventory::description_preview(&description).unwrap(),
            output_inventory::Review::Description { text, truncated: false } if text == "简介"
        ));
        fs::write(directory.join("other.json"), b"{}").unwrap();
        assert!(output_inventory::review_file(&task, "other.json").is_err());
        fs::remove_file(directory.join("other.json")).unwrap();
        task.audio_files.push("manual.exe".into());
        fs::write(directory.join("manual.exe"), b"unrelated file").unwrap();
        assert!(output_inventory::review_file(&task, "manual.exe").is_err());
        task.audio_files.clear();
        fs::remove_file(directory.join("manual.exe")).unwrap();
        assert_eq!(
            output_inventory::video_file(&task, "课件.mp4").unwrap(),
            primary
        );
        assert!(output_inventory::video_file(&task, "课件.zh-Hans.srt").is_err());
        assert!(output_inventory::video_file(&task, "../sibling.mp4").is_err());
        fs::remove_file(primary).unwrap();
        assert_eq!(output_inventory::playback_file(&task).unwrap(), None);
        let result = serde_json::to_value(output_inventory::inventory(&task).unwrap()).unwrap();
        assert_eq!(result["missingPrimary"], true);
        assert_eq!(result["files"].as_array().unwrap().len(), 4);
        assert!(output_inventory::file(&task, "课件.mp4").is_err());
        assert!(output_inventory::review_file(&task, "课件.mp4").is_err());

        let chapters = directory.join("章节");
        fs::create_dir(&chapters).unwrap();
        fs::write(chapters.join("001 - 开场.mp4"), b"chapter video").unwrap();
        task.output_path = Some(directory.to_string_lossy().into_owned());
        task.options.advanced.split_chapters = true;
        let result = serde_json::to_value(output_inventory::inventory(&task).unwrap()).unwrap();
        assert_eq!(result["missingPrimary"], true);
        assert_eq!(result["files"][0]["name"], "章节/001 - 开场.mp4");
        assert_eq!(result["files"][0]["primary"], false);
        assert_eq!(
            output_inventory::file(&task, "章节/001 - 开场.mp4").unwrap(),
            chapters.join("001 - 开场.mp4")
        );
        assert!(output_inventory::file(&task, "章节/../封面.webp").is_err());
        assert_eq!(
            output_inventory::video_file(&task, "章节/001 - 开场.mp4").unwrap(),
            chapters.join("001 - 开场.mp4")
        );

        let legacy = directory.parent().unwrap().join("legacy.mp4");
        fs::write(&legacy, b"downloaded in an older release").unwrap();
        fs::write(legacy.with_extension("txt"), b"unrelated file").unwrap();
        task.output_path = Some(legacy.to_string_lossy().into_owned());
        let result = serde_json::to_value(output_inventory::inventory(&task).unwrap()).unwrap();
        assert_eq!(result["files"].as_array().unwrap().len(), 1);
        assert_eq!(result["files"][0]["name"], "legacy.mp4");
        assert_eq!(
            output_inventory::playback_file(&task).unwrap(),
            Some(legacy.clone())
        );
        assert!(output_inventory::file(&task, "legacy.txt").is_err());
        assert!(output_inventory::review_file(&task, "legacy.txt").is_err());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&legacy, directory.join("alias.mp4")).unwrap();
            task.output_path = Some(directory.to_string_lossy().into_owned());
            assert!(output_inventory::file(&task, "alias.mp4").is_err());
            assert!(output_inventory::review_file(&task, "alias.mp4").is_err());
            let moved = directory.with_extension("moved");
            fs::rename(&directory, &moved).unwrap();
            std::os::unix::fs::symlink(moved, &directory).unwrap();
            assert!(output_inventory::inventory(&task).is_err());
        }
    }

    #[test]
    fn completed_playback_chooses_the_main_media_and_keeps_multi_output_selection_explicit() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue(vec![media(1), media(2)], options(Mode::Video))
            .unwrap();
        let mut tasks = queue.snapshot().tasks;
        let mut task = tasks.remove(0);
        let directory = published_dir(&task);
        fs::create_dir_all(&directory).unwrap();
        for name in ["课程.mp4", "课程 WAV 音轨.wav", "封面.jpg", "另一段.mp4"] {
            fs::write(directory.join(name), b"completed media fixture").unwrap();
        }
        task.status = Status::Done;
        task.output_path = Some(directory.to_string_lossy().into_owned());
        task.options.mode = Mode::Pack;
        task.options.pack_video = true;
        task.media_files = vec!["课程.mp4".into()];
        task.audio_files = vec!["课程 WAV 音轨.wav".into()];
        assert_eq!(
            crate::output_inventory::playback_file(&task).unwrap(),
            Some(directory.join("课程.mp4"))
        );
        task.media_files.push("另一段.mp4".into());
        assert_eq!(crate::output_inventory::playback_file(&task).unwrap(), None);
        task.media_files = vec!["课程.mp4".into()];
        task.options.keep_source_tracks = true;
        let subtitle_copy = "课程 - 软字幕.mp4";
        let retained_audio = "原始轨道/audio/课程.m4a";
        fs::write(directory.join(subtitle_copy), b"subtitle version").unwrap();
        fs::create_dir_all(directory.join("原始轨道/audio")).unwrap();
        fs::write(directory.join(retained_audio), b"retained audio").unwrap();
        task.transcription_files.push(subtitle_copy.into());
        fs::rename(directory.join("课程.mp4"), temp.path().join("已移动的成品.mp4")).unwrap();
        assert_eq!(crate::output_inventory::playback_file(&task).unwrap(), None);
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(&task).unwrap()).unwrap();
        assert_eq!(inventory["missingPrimary"], true);
        let files = inventory["files"].as_array().unwrap();
        let by_name = |name: &str| files.iter().find(|file| file["name"] == name).unwrap();
        assert_eq!(by_name("另一段.mp4")["primary"], false);
        assert_eq!(by_name(subtitle_copy)["transcription"], true);
        assert_eq!(by_name(retained_audio)["sourceTrack"], true);
        for name in [subtitle_copy, retained_audio] {
            let (path, kind) = crate::output_inventory::review_file(&task, name).unwrap();
            assert_eq!(path, directory.join(name));
            assert!(matches!(kind, crate::output_inventory::ReviewKind::Media));
        }

        let mut audio = tasks.remove(0);
        let audio_dir = published_dir(&audio);
        fs::create_dir_all(&audio_dir).unwrap();
        let output = audio_dir.join("广播.mp3");
        fs::write(&output, b"completed audio").unwrap();
        audio.options.mode = Mode::Audio;
        audio.output_path = Some(output.to_string_lossy().into_owned());
        assert_eq!(
            crate::output_inventory::playback_file(&audio).unwrap(),
            Some(output)
        );
    }

    #[test]
    fn moving_pending_tasks_and_starting_scheduled_tasks_early_persist() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("schedule.sqlite3");
        let tools = Tools::discover(directory.path(), directory.path().join("cache"));
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: FolderBy::Flat,
            connection: Default::default(),
            transcription: Default::default(),
        };
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let recipe = options(Mode::Video);
        let at = now_seconds() + 600;
        queue
            .enqueue_scheduled(vec![media(1)], recipe.clone(), None, at, false)
            .unwrap();
        queue.enqueue(vec![media(2), media(3)], recipe).unwrap();
        let snapshot = queue.snapshot();
        let original = &snapshot.tasks;
        assert_eq!(original[0].scheduled_at, Some(at));
        assert!(queue.action(&original[0].id, "prioritize").is_err());
        queue.action(&original[2].id, "prioritize").unwrap();
        assert_eq!(queue.snapshot().tasks[0].id, original[2].id);
        queue.action(&original[0].id, "start_now").unwrap();
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        let snapshot = queue.snapshot();
        assert!(snapshot.paused);
        assert_eq!(snapshot.tasks[0].id, original[0].id);
        assert_eq!(snapshot.tasks[0].scheduled_at, None);
        assert_eq!(snapshot.tasks[1].id, original[2].id);
        assert_eq!(snapshot.tasks[2].id, original[1].id);
        assert!(snapshot
            .tasks
            .iter()
            .all(|task| task.status == Status::Waiting));
    }

    pub(super) fn paused_queue(directory: &Path) -> Queue {
        let settings = Settings {
            destination: directory.join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: FolderBy::Flat,
            transcription: Default::default(),
            connection: Default::default(),
        };
        let tools = Tools::discover(directory, directory.join("cache"));
        let queue = Queue::open(&directory.join("queue.sqlite3"), settings, tools).unwrap();
        queue.set_paused(true).unwrap();
        queue
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn batch_tags_keep_original_order_and_saved_copies_across_partial_retries() {
        use crate::batch_media::{self, Source};
        use crate::batch_media_tags::{self as tags, ExportOptions, Position};
        use crate::media_tags::MediaTags;
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, work.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let original = work.path().join("课程.flac");
            let generated = std::process::Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=d=0.3",
                    "-metadata",
                    "title=保留原题",
                    "-metadata",
                    "genre=旧流派",
                ])
                .arg(&original)
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "{}",
                String::from_utf8_lossy(&generated.stderr)
            );
            let original_bytes = fs::read(&original).unwrap();
            let queue = paused_queue(work.path());
            queue
                .enqueue((1..=2).map(media).collect(), options(Mode::Audio))
                .unwrap();
            let history = {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                let mut files = Vec::new();
                for task in &mut next.tasks {
                    let folder = published_dir(task);
                    fs::create_dir_all(&folder).unwrap();
                    let path = folder.join("课程.flac");
                    fs::copy(&original, &path).unwrap();
                    task.media_files = vec!["课程.flac".into()];
                    mark_completed(task, path.clone(), &mut next.download_batches);
                    files.push((task.id.clone(), path));
                }
                runtime.commit(next).unwrap();
                files
            };
            let unsupported = work.path().join("音频.wma");
            fs::write(&unsupported, b"unsupported").unwrap();
            let (local_plan, local) =
                batch_media::discover_local(vec![original.clone(), unsupported]).unwrap();
            let selected = tags::filter_supported(local_plan);
            assert_eq!(selected.files.len(), 1);
            assert!(selected.warnings[0].contains("音频.wma"));
            let preview =
                tags::discover(&queue, history.iter().map(|(id, _)| id.clone()).collect()).unwrap();
            assert_eq!(preview.files.len(), 2);
            fs::remove_file(&history[1].1).unwrap();
            let history_source = |index: usize| Source::History {
                task_id: history[index].0.clone(),
                name: "课程.flac".into(),
            };
            let local_source = || {
                let Source::Local { local_id, name } = &selected.files[0].source else {
                    panic!("expected a local media file");
                };
                Source::Local {
                    local_id: *local_id,
                    name: name.clone(),
                }
            };
            let positions = |numbers: &[u16]| -> Vec<Position> {
                serde_json::from_value(serde_json::json!(numbers
                    .iter()
                    .map(|number| serde_json::json!({ "number": number, "track": 40 + number }))
                    .collect::<Vec<_>>()))
                .unwrap()
            };
            let edits = MediaTags {
                album: Some("进阶课程".into()),
                genre: Some(String::new()),
                ..Default::default()
            };
            assert!(tags::validate(
                &[local_source(), history_source(0)],
                &positions(&[1, 1]),
                &edits
            )
            .is_err());
            assert!(tags::validate(&[local_source()], &positions(&[101]), &edits).is_err());
            assert!(
                tags::validate(&[local_source()], &positions(&[1]), &MediaTags::default()).is_ok()
            );

            let (cancelling, cancel) = watch::channel(false);
            let export = |destination, resume| ExportOptions {
                destination,
                resume,
                tags: edits.clone(),
                ffmpeg,
                ffprobe,
                local: &local,
            };
            let result = tags::export(
                &queue,
                vec![history_source(0), history_source(1), local_source()],
                positions(&[1, 2, 3]),
                export(work.path(), false),
                cancel,
                |progress| {
                    if progress.finished == 2 {
                        cancelling.send_replace(true);
                    }
                },
            )
            .await
            .unwrap();
            let directory = PathBuf::from(result.directory.as_ref().unwrap());
            let receipt = serde_json::to_value(result).unwrap();
            assert_eq!(receipt["cancelled"], true);
            assert_eq!(receipt["results"][0]["output"], "001 - 课程.flac");
            assert!(receipt["results"][1]["error"].is_string());
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
            let saved_before_retry = fs::read(directory.join("001 - 课程.flac")).unwrap();
            fs::copy(&original, &history[1].1).unwrap();
            let (_alive, cancel) = watch::channel(false);
            let resumed = tags::export(
                &queue,
                vec![history_source(1), local_source()],
                positions(&[2, 3]),
                export(&directory, true),
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(resumed.directory.as_deref(), directory.to_str());
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 3);
            assert_eq!(
                fs::read(directory.join("001 - 课程.flac")).unwrap(),
                saved_before_retry
            );
            for position in 1..=3 {
                let name = format!("{position:03} - 课程.flac");
                let output = crate::history_merge::inspect_output(&directory.join(name), ffprobe)
                    .await
                    .unwrap();
                let output = serde_json::to_value(output).unwrap();
                let tags = &output["tags"];
                assert_eq!(tags["track"], (40 + position).to_string());
                assert_eq!(tags["album"], "进阶课程");
                assert_eq!(tags["title"], "保留原题");
                assert!(tags.get("genre").is_none());
            }
            for file in [original, history[0].1.clone(), history[1].1.clone()] {
                assert_eq!(fs::read(file).unwrap(), original_bytes);
            }
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn history_video_batch_keeps_completed_copies_through_failures_and_cancellation() {
        use crate::{batch_video_conversion as conversion, editing_video::ExportFormat};
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, work.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let fixture = work.path().join("source.mp4");
            let generated = std::process::Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=s=96x64:r=12:d=1",
                    "-c:v",
                    "libx264",
                ])
                .arg(&fixture)
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "{}",
                String::from_utf8_lossy(&generated.stderr)
            );
            let queue = paused_queue(work.path());
            queue
                .enqueue((1..=3).map(media).collect(), options(Mode::Video))
                .unwrap();
            let names = {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                let mut paths = Vec::new();
                for task in &mut next.tasks {
                    let directory = published_dir(task);
                    fs::create_dir_all(&directory).unwrap();
                    let path = directory.join("素材.mp4");
                    fs::copy(&fixture, &path).unwrap();
                    task.media_files = vec!["素材.mp4".into()];
                    mark_completed(task, path.clone(), &mut next.download_batches);
                    paths.push(path);
                }
                runtime.commit(next).unwrap();
                paths
            };
            let ids: Vec<_> = queue
                .snapshot()
                .tasks
                .into_iter()
                .map(|task| task.id)
                .collect();
            let preview =
                serde_json::to_value(conversion::discover(&queue, ids.clone()).unwrap()).unwrap();
            assert_eq!(preview["files"].as_array().unwrap().len(), 3);
            fs::remove_file(&names[1]).unwrap();
            let sources = |indices: &[usize]| {
                indices
                    .iter()
                    .map(|&index| conversion::VideoSource {
                        task_id: ids[index].clone(),
                        name: "素材.mp4".into(),
                    })
                    .collect::<Vec<_>>()
            };
            assert!(conversion::validate(&sources(&[0, 0])).is_err());
            let options = || conversion::ExportOptions {
                destination: work.path(),
                format: ExportFormat::Mkv,
                ffmpeg,
                ffprobe,
            };
            let (_alive, cancel) = watch::channel(false);
            let result = conversion::export(&queue, sources(&[0, 1, 2]), options(), cancel, |_| {})
                .await
                .unwrap();
            let directory = PathBuf::from(result.directory.as_ref().unwrap());
            let result = serde_json::to_value(result).unwrap();
            assert_eq!(result["results"][0]["output"], "001 - 素材.mkv");
            assert!(result["results"][1]["error"].is_string());
            assert_eq!(result["results"][2]["output"], "003 - 素材.mkv");
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
            for name in [&names[0], &names[2]] {
                assert_eq!(fs::read(name).unwrap(), fs::read(&fixture).unwrap());
            }
            let (stop, cancel) = watch::channel(false);
            let updates = std::cell::Cell::new(0);
            let result = conversion::export(&queue, sources(&[0, 2]), options(), cancel, |_| {
                if updates.replace(updates.get() + 1) == 1 {
                    stop.send_replace(true);
                }
            })
            .await
            .unwrap();
            let directory = PathBuf::from(result.directory.as_ref().unwrap());
            let result = serde_json::to_value(result).unwrap();
            assert_eq!(result["cancelled"], true);
            assert_eq!(result["results"].as_array().unwrap().len(), 1);
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn batch_exports_history_and_local_tracks_with_partial_results() {
        use crate::{
            batch_media,
            batch_track_export::{self, ExportOptions},
        };
        use std::process::Command;

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let queue = paused_queue(root.path());
            let recipe = DownloadOptions {
                container: "mkv".into(),
                ..options(Mode::Video)
            };
            queue.enqueue(vec![media(1)], recipe).unwrap();
            let task = queue.snapshot().tasks.into_iter().next().unwrap();
            let history = published_dir(&task).join("双语采访.mkv");
            fs::create_dir_all(history.parent().unwrap()).unwrap();
            let captions = root.path().join("采访字幕.srt");
            fs::write(&captions, "1\n00:00:00,100 --> 00:00:00,900\nInterview\n").unwrap();
            let seed = Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=96x64:rate=10:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:duration=1",
                    "-i",
                ])
                .arg(&captions)
                .args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-map",
                    "2:a:0",
                    "-map",
                    "3:s:0",
                    "-c:v",
                    "ffv1",
                    "-c:a:0",
                    "aac",
                    "-c:a:1",
                    "flac",
                    "-disposition:a:0",
                    "0",
                    "-disposition:a:1",
                    "default",
                    "-metadata:s:a:0",
                    "language=eng",
                    "-metadata:s:a:1",
                    "language=fra",
                    "-metadata:s:s:0",
                    "language=eng",
                ])
                .arg(&history)
                .output()
                .unwrap();
            assert!(
                seed.status.success(),
                "{}",
                String::from_utf8_lossy(&seed.stderr)
            );
            let original = fs::read(&history).unwrap();
            {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                mark_completed(
                    &mut next.tasks[0],
                    history.clone(),
                    &mut next.download_batches,
                );
                runtime.commit(next).unwrap();
            }
            let local = root.path().join("双语采访.mkv");
            fs::copy(&history, &local).unwrap();
            let silent = root.path().join("静音.mkv");
            assert!(Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=96x64:rate=10:duration=1",
                    "-c:v",
                    "ffv1",
                ])
                .arg(&silent)
                .status()
                .unwrap()
                .success());
            let (picked, approvals) =
                batch_media::discover_local(vec![silent.clone(), local.clone()]).unwrap();
            let selected = || {
                let history = batch_media::discover(&queue, vec![task.id.clone()]).unwrap();
                history
                    .files
                    .into_iter()
                    .map(|file| file.source)
                    .chain(picked.files.iter().map(|file| {
                        serde_json::from_value(serde_json::to_value(&file.source).unwrap()).unwrap()
                    }))
                    .collect::<Vec<_>>()
            };
            let export_options = |format, tracks| ExportOptions {
                destination: root.path(),
                tracks: serde_json::from_value(
                    json!({ "kind": "audio", "format": format, "tracks": tracks, "bitrate": 192 }),
                )
                .unwrap(),
                ffmpeg,
                ffprobe,
                local: &approvals,
            };
            let (_sender, cancel) = watch::channel(false);
            let receipt = batch_track_export::export(
                &queue,
                selected(),
                export_options("original", "default"),
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
            let result = serde_json::to_value(receipt).unwrap();
            assert_eq!(
                result["results"][0]["files"],
                json!(["001 - 双语采访/音轨 03 - fra.flac"])
            );
            assert_eq!(result["results"][1]["files"], json!([]));
            assert_eq!(result["results"][1]["error"], "文件没有可导出的音轨。");
            assert_eq!(
                result["results"][2]["files"],
                json!(["003 - 双语采访/音轨 03 - fra.flac"])
            );
            assert!(directory
                .join("001 - 双语采访/音轨 03 - fra.flac")
                .is_file());
            assert_eq!(fs::read_dir(directory).unwrap().count(), 2);

            let (sender, cancel) = watch::channel(false);
            let receipt = batch_track_export::export(
                &queue,
                selected(),
                export_options("editingWav", "all"),
                cancel,
                |progress| {
                    if progress.finished == 1 {
                        sender.send_replace(true);
                    }
                },
            )
            .await
            .unwrap();
            let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
            let result = serde_json::to_value(receipt).unwrap();
            assert_eq!(result["cancelled"], true);
            assert_eq!(result["results"].as_array().unwrap().len(), 1);
            assert_eq!(
                result["results"][0]["files"],
                json!([
                    "001 - 双语采访/音轨 02 - eng.wav",
                    "001 - 双语采访/音轨 03 - fra.wav"
                ])
            );
            for name in result["results"][0]["files"].as_array().unwrap() {
                let spec = crate::history_merge::inspect_output(
                    &directory.join(name.as_str().unwrap()),
                    ffprobe,
                )
                .await
                .unwrap();
                assert_eq!(spec.tracks.len(), 1);
                assert_eq!(spec.tracks[0].codec.as_deref(), Some("pcm_s24le"));
            }
            assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
            let subtitle_options = ExportOptions {
                tracks: serde_json::from_value(json!({
                    "kind": "subtitle", "format": "srt", "tracks": "all", "languages": ["en"],
                }))
                .unwrap(),
                ..export_options("original", "default")
            };
            subtitle_options.tracks.validate().unwrap();
            let (_sender, cancel) = watch::channel(false);
            let receipt =
                batch_track_export::export(&queue, selected(), subtitle_options, cancel, |_| {})
                    .await
                    .unwrap();
            let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
            let result = serde_json::to_value(receipt).unwrap();
            assert_eq!(result["results"][1]["error"], "文件没有内嵌字幕。");
            for (index, prefix) in [(0, "001"), (2, "003")] {
                let output = format!("{prefix} - 双语采访/字幕 04 - eng.srt");
                assert_eq!(result["results"][index]["files"], json!([&output]));
                let content = fs::read_to_string(directory.join(output)).unwrap();
                assert!(content.contains("00:00:00,100 --> 00:00:00,900\nInterview"));
            }
            assert_eq!(fs::read_dir(directory).unwrap().count(), 2);
            let audio_options = ExportOptions {
                tracks: serde_json::from_value(json!({
                    "kind": "audio", "format": "editingWav", "tracks": "default", "bitrate": 192, "loudness": "podcast",
                })).unwrap(),
                ..export_options("original", "default")
            };
            audio_options.tracks.validate().unwrap();
            let (_sender, cancel) = watch::channel(false);
            let receipt =
                batch_track_export::export(&queue, selected(), audio_options, cancel, |_| {})
                    .await
                    .unwrap();
            let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
            let result = serde_json::to_value(receipt).unwrap();
            assert_eq!(result["results"][1]["error"], "文件没有可导出的音轨。");
            for (index, prefix) in [(0, "001"), (2, "003")] {
                let output = format!("{prefix} - 双语采访/音轨 03 - fra.wav");
                assert_eq!(result["results"][index]["files"], json!([&output]));
                assert!(directory.join(output).is_file());
            }
            let mut sizes = Vec::new();
            for quality in [0, 10] {
                let audio_options = ExportOptions {
                    tracks: serde_json::from_value(json!({
                        "kind": "audio", "format": "mp3", "tracks": "default", "bitrate": 192,
                        "audioQuality": quality,
                    }))
                    .unwrap(),
                    ..export_options("original", "default")
                };
                audio_options.tracks.validate().unwrap();
                let (_sender, cancel) = watch::channel(false);
                let receipt =
                    batch_track_export::export(&queue, selected(), audio_options, cancel, |_| {})
                        .await
                        .unwrap();
                let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
                let result = serde_json::to_value(receipt).unwrap();
                let mut variant = Vec::new();
                for (index, prefix) in [(0, "001"), (2, "003")] {
                    let output = format!("{prefix} - 双语采访/音轨 03 - fra.mp3");
                    assert_eq!(result["results"][index]["files"], json!([&output]));
                    variant.push(fs::metadata(directory.join(output)).unwrap().len());
                }
                sizes.push(variant);
            }
            assert!(
                sizes[0].iter().zip(&sizes[1]).all(|(high, low)| high > low),
                "{sizes:?}"
            );
            assert_eq!(fs::read(history).unwrap(), original);
            assert_eq!(fs::read(local).unwrap(), original);
            assert!(silent.is_file());
        });
    }

    #[test]
    fn subtitle_batch_skips_existing_files_and_stops_when_service_is_unavailable() {
        use crate::{
            automatic_transcription::SourceStamp,
            batch_media::{self, Source},
            batch_transcription::Stage,
            output_inventory,
            subtitle_translation::{history, Translator},
        };

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        queue
            .enqueue(vec![media(1), media(2)], options(Mode::Subs))
            .unwrap();
        let task = queue.snapshot().tasks[0].clone();
        let other = queue.snapshot().tasks[1].clone();
        let folder = published_dir(&task);
        let other_folder = published_dir(&other);
        let existing = "existing.en.srt";
        let malformed = "broken.en.srt";
        let service_error = "service.en.vtt";
        let pending = "waiting.en.ass";
        let text = "1\n00:00:00,500 --> 00:00:01,000\nHello.\n";
        let translation = "1\n00:00:00,500 --> 00:00:01,000\n你好。\n";
        let vtt = "WEBVTT\n\n00:00.500 --> 00:01.000\nHello.\n";
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&other_folder).unwrap();
        fs::write(folder.join(existing), text).unwrap();
        fs::write(folder.join(malformed), "no timings").unwrap();
        fs::write(folder.join(service_error), vtt).unwrap();
        fs::write(folder.join(pending), "fixture for an untouched entry").unwrap();
        fs::write(folder.join("transcript.txt"), "Not timed").unwrap();
        fs::write(other_folder.join("other.en.srt"), text).unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for (entry, destination) in next.tasks.iter_mut().zip([&folder, &other_folder]) {
                entry.status = Status::Done;
                entry.output_path = Some(destination.to_string_lossy().into_owned());
            }
            runtime.commit(next).unwrap();
        }
        let original = folder.join(existing);
        let stamp = SourceStamp::from_metadata(&original.metadata().unwrap()).unwrap();
        let saved = queue
            .save_subtitle_translation(&task.id, existing, &original, stamp, translation, false, None, None)
            .unwrap();
        let discover = |bilingual| batch_media::discover_subtitles(&queue, vec![task.id.clone()], bilingual).unwrap();
        let names = discover(false)
            .files
            .into_iter()
            .map(|entry| entry.source.name().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, [malformed, service_error, pending]);
        assert!(discover(true).files.iter().any(|entry| entry.source.name() == existing));
        let source = |name: &str| Source::History {
            task_id: task.id.clone(),
            name: name.into(),
        };
        let translator = Translator::for_test("http://127.0.0.1:0/chat/completions".into());
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let receipt = tauri::async_runtime::block_on(history::export(
            &queue,
            [malformed, existing, service_error, pending]
                .into_iter()
                .map(source)
                .collect(),
            true,
            None,
            None,
            &translator,
            cancel,
            |_| {},
        ));
        assert_eq!(
            receipt
                .results
                .iter()
                .map(|row| row.source.name())
                .collect::<Vec<_>>(),
            [malformed, existing, service_error]
        );
        assert!(receipt.results[0]
            .error
            .as_deref()
            .unwrap()
            .contains("带时间"));
        assert!(receipt.results[1].error.is_none());
        assert!(receipt.results[2]
            .error
            .as_deref()
            .unwrap()
            .contains("DeepSeek"));
        assert_eq!(receipt.files, [saved.clone()]);
        assert!(!receipt.cancelled);
        assert_eq!(fs::read_to_string(&saved).unwrap(), translation);

        let bilingual = Translator::for_test("http://127.0.0.1:0/chat/completions".into()).with_bilingual(true);
        let (_stop, cancel) = tokio::sync::watch::channel(false);
        let missing_bilingual = tauri::async_runtime::block_on(history::export(
            &queue, vec![source(existing)], true, None, None, &bilingual, cancel, |_| {},
        ));
        assert!(missing_bilingual.files.is_empty());
        assert!(missing_bilingual.results[0].error.as_deref().unwrap().contains("DeepSeek"));

        let (stop, cancel) = tokio::sync::watch::channel(false);
        let stopped = tauri::async_runtime::block_on(history::export(
            &queue,
            vec![source(existing), source(service_error)],
            true,
            None,
            None,
            &translator,
            cancel,
            |progress| {
                if progress.stage == Stage::Inspect && progress.finished == 1 {
                    stop.send_replace(true);
                }
            },
        ));
        assert!(stopped.cancelled);
        assert_eq!(stopped.results.len(), 1);
        assert_eq!(stopped.files, [saved.clone()]);
        let task = queue.finished_task(&task.id).unwrap();
        assert_eq!(
            output_inventory::untranslated_subtitles(&task, false).unwrap(),
            [malformed, service_error, pending]
        );
        fs::remove_file(saved).unwrap();
        assert_eq!(
            output_inventory::untranslated_subtitles(&task, false).unwrap(),
            [malformed, existing, service_error, pending]
        );
    }

    #[test]
    fn translated_subtitles_survive_reopening_and_never_overwrite_a_file() {
        use crate::{automatic_transcription::SourceStamp, output_inventory};

        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        queue.enqueue(vec![media(1)], options(Mode::Subs)).unwrap();
        let id = queue.snapshot().tasks[0].id.clone();
        let name = "example.en.srt";
        let source = root.path().join(name);
        let collision = root.path().join("example.en - 简体中文.srt");
        let input = "1\n00:00:00,500 --> 00:00:01,000\nHello.\n";
        let translated = "1\n00:00:00,500 --> 00:00:01,000\n你好。\n";
        fs::write(&source, input).unwrap();
        fs::write(&collision, "existing subtitle").unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            task.status = Status::Done;
            task.output_path = Some(source.to_string_lossy().into_owned());
            task.subtitle_files = vec![name.into()];
            runtime.commit(next).unwrap();
        }
        let stamp = SourceStamp::from_metadata(&source.metadata().unwrap()).unwrap();
        let manual_id = Uuid::new_v4();
        let subtitle_source = crate::batch_media::Source::History {
            task_id: id.clone(),
            name: name.into(),
        };
        let job = manual_transcription::Job::new(
            manual_id,
            manual_transcription::Work::Translation {
                skip_existing: true,
                bilingual: false,
                embedded_track: None,
            },
            vec![subtitle_source.clone()],
            &HashMap::new(),
            None,
        )
        .unwrap();
        queue.save_manual_transcription_job(&job).unwrap();
        assert!(queue
            .save_subtitle_translation(&id, name, &source, stamp, translated, false, None, Some(Uuid::new_v4()),)
            .is_err());
        let path = queue
            .save_subtitle_translation(&id, name, &source, stamp, translated, false, None, Some(manual_id))
            .unwrap();
        let result = path.file_name().unwrap().to_str().unwrap();
        assert_eq!(result, "example.en - 简体中文 (2).srt");
        assert_eq!(path.parent(), source.parent());
        assert_eq!(fs::read_to_string(&source).unwrap(), input);
        assert_eq!(fs::read_to_string(&collision).unwrap(), "existing subtitle");
        assert_eq!(fs::read_to_string(&path).unwrap(), translated);
        let bilingual = "1\n00:00:01,000 --> 00:00:02,000\n你好。\nHello.\n";
        let bilingual_path = queue
            .save_subtitle_translation(&id, name, &source, stamp, bilingual, true, None, None)
            .unwrap();
        assert_eq!(bilingual_path, root.path().join("example.en - 双语字幕.srt"));
        drop(queue);

        let queue = paused_queue(root.path());
        let record = json!(queue.list_manual_transcription_jobs().unwrap());
        assert_eq!(record[0]["kind"], "translation");
        assert_eq!(record[0]["phase"], "finished");
        assert_eq!(record[0]["sources"][0]["files"], json!([result]));
        assert_eq!(
            queue.manual_transcription_file(manual_id, 0, 0).unwrap(),
            path
        );
        assert!(queue.resume_manual_transcription_job(manual_id, false).is_err());
        let task = queue.finished_task(&id).unwrap();
        let inventory = json!(output_inventory::inventory(&task).unwrap());
        let files = inventory["files"].as_array().unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0]["name"], name);
        let translated_file = files.iter().find(|file| file["name"] == result).unwrap();
        assert_eq!(translated_file["translationSource"], name);
        assert_eq!(translated_file["primary"], false);
        assert_eq!(output_inventory::file(&task, result).unwrap(), path);
        assert_eq!(output_inventory::available_subtitle_translation(&task, name, false, None), Some(path));
        assert_eq!(output_inventory::available_subtitle_translation(&task, name, true, None), Some(bilingual_path.clone()));
        let bilingual_file = files.iter().find(|file| file["bilingualTranslation"] == true).unwrap();
        assert_eq!(bilingual_file["translationSource"], name);
        assert_eq!(fs::read_to_string(&bilingual_path).unwrap(), bilingual);
        assert!(output_inventory::untranslated_subtitles(&task, true).unwrap().is_empty());

        fs::write(&source, "Modified subtitle").unwrap();
        assert!(queue
            .save_subtitle_translation(&id, name, &source, stamp, translated, false, None, None)
            .is_err());
        assert!(!root.path().join("example.en - 简体中文 (3).srt").exists());
    }

    #[test]
    #[ignore = "requires the local translation fixture in tests/run_media_smoke.py"]
    fn translates_existing_webvtt_to_bilingual_and_reuses_that_variant() {
        use crate::{
            batch_media::Source,
            subtitle_translation::{history, Translator},
        };

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let queue = paused_queue(root.path());
            queue.enqueue(vec![media(1)], options(Mode::Subs)).unwrap();
            let task = queue.snapshot().tasks[0].clone();
            let folder = published_dir(&task);
            fs::create_dir_all(&folder).unwrap();
            let name = "source.en.vtt";
            let original = "WEBVTT\n\n00:01.150 --> 00:02.500\nHello.\n";
            fs::write(folder.join(name), original).unwrap();
            {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                next.tasks[0].status = Status::Done;
                next.tasks[0].output_path = Some(folder.to_string_lossy().into_owned());
                runtime.commit(next).unwrap();
            }
            let sources = || {
                vec![Source::History {
                    task_id: task.id.clone(),
                    name: name.into(),
                }]
            };
            let endpoint = std::env::var("QD_TEST_BASE_URL").unwrap() + "/caption-fixture";
            let (_stop, cancel) = tokio::sync::watch::channel(false);
            for (bilingual, label, text) in [
                (false, "简体中文", "你好。"),
                (true, "双语字幕", "你好。\nHello."),
            ] {
                let translator = Translator::for_test(endpoint.clone()).with_bilingual(bilingual);
                let result = history::export(
                    &queue,
                    sources(),
                    true,
                    None,
                    None,
                    &translator,
                    cancel.clone(),
                    |_| {},
                )
                .await;
                let path = folder.join(format!("source.en - {label}.srt"));
                assert_eq!(
                    result.files.as_slice(),
                    std::slice::from_ref(&path),
                    "{:?}",
                    result.results[0].error
                );
                assert_eq!(
                    fs::read_to_string(&path).unwrap(),
                    format!("1\n00:00:01,150 --> 00:00:02,500\n{text}\n\n")
                );
                let unavailable = Translator::for_test("http://127.0.0.1:0/caption-fixture".into())
                    .with_bilingual(bilingual);
                let reused = history::export(
                    &queue,
                    sources(),
                    true,
                    None,
                    None,
                    &unavailable,
                    cancel.clone(),
                    |_| {},
                )
                .await;
                assert_eq!(reused.files, result.files);
            }
            assert_eq!(fs::read_to_string(folder.join(name)).unwrap(), original);
        });
    }

    #[test]
    #[ignore = "requires bundled media tools and the local translation fixture"]
    fn translates_and_reopens_the_selected_embedded_subtitle_track() {
        use crate::{
            batch_media::Source,
            batch_transcription::ManualJob,
            output_inventory,
            subtitle_translation::{history, Translator},
        };

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let (ffmpeg, _) = tools.ffmpeg_tools().unwrap();
            let database = root.path().join("queue.sqlite3");
            let settings = Settings {
                destination: root.path().join("Downloads").to_string_lossy().into_owned(),
                concurrency: 1,
                connection: Default::default(),
                transcription: Default::default(),
                folder_by: Default::default(),
            };
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
            let task = queue.snapshot().tasks[0].clone();
            let directory = published_dir(&task);
            fs::create_dir_all(&directory).unwrap();
            let name = "采访.mkv";
            let video = directory.join(name);
            let first = root.path().join("first.srt");
            let second = root.path().join("second.srt");
            fs::write(&first, "1\n00:00:00,250 --> 00:00:01,000\n已经是中文。\n").unwrap();
            fs::write(&second, "1\n00:00:01,150 --> 00:00:02,500\nHello.\n").unwrap();
            let ffmpeg = std::process::Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(std::env::var_os("QD_TEST_FIXTURE_MEDIA").unwrap())
                .arg("-i")
                .arg(first)
                .arg("-i")
                .arg(second)
                .args([
                    "-map", "0:v:0", "-map", "1:s:0", "-map", "2:s:0", "-c", "copy",
                ])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                ffmpeg.status.success(),
                "{}",
                String::from_utf8_lossy(&ffmpeg.stderr)
            );
            let original = fs::read(&video).unwrap();
            {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                let task = &mut next.tasks[0];
                task.status = Status::Done;
                task.media_files = vec![name.into()];
                task.output_path = Some(directory.to_string_lossy().into_owned());
                runtime.commit(next).unwrap();
            }
            let source = Source::History {
                task_id: task.id.clone(),
                name: name.into(),
            };
            let options = manual_transcription::Work::Translation {
                skip_existing: false,
                bilingual: true,
                embedded_track: Some(2),
            };
            let job_id = Uuid::new_v4();
            let job = manual_transcription::Job::new(
                job_id,
                options,
                vec![source.clone()],
                &HashMap::new(),
                None,
            )
            .unwrap();
            queue.save_manual_transcription_job(&job).unwrap();
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            let job = queue.resume_manual_transcription_job(job_id, false).unwrap();
            assert!(matches!(
                job.work,
                manual_transcription::Work::Translation {
                    bilingual: true,
                    embedded_track: Some(2),
                    ..
                }
            ));
            let translator = Translator::for_test(
                std::env::var("QD_TEST_BASE_URL").unwrap() + "/caption-fixture",
            )
            .with_bilingual(true);
            let (_stop, cancel) = tokio::sync::watch::channel(false);
            let stages = std::sync::Mutex::new(Vec::new());
            let result = history::export(
                &queue,
                job.pending_sources(),
                false,
                Some(2),
                Some(ManualJob {
                    id: job_id,
                    completed: 0,
                }),
                &translator,
                cancel.clone(),
                |progress| stages.lock().unwrap().push(progress.stage),
            )
            .await;
            let output = directory.join("采访 - 字幕03 - 双语字幕.srt");
            assert_eq!(
                result.files.as_slice(),
                std::slice::from_ref(&output),
                "{:?}",
                result.results[0].error
            );
            assert_eq!(
                queue.manual_transcription_file(job_id, 0, 0).unwrap(),
                output
            );
            assert_eq!(
                fs::read_to_string(&output).unwrap(),
                "1\n00:00:01,150 --> 00:00:02,500\n你好。\nHello.\n\n"
            );
            assert!(stages
                .into_inner()
                .unwrap()
                .contains(&crate::batch_transcription::Stage::ExtractSubtitle));
            let inventory = json!(output_inventory::inventory(
                &queue.finished_task(&task.id).unwrap()
            )
            .unwrap());
            let files = inventory["files"].as_array().unwrap();
            assert_eq!(files.len(), 2);
            let translated = files
                .iter()
                .find(|file| file["bilingualTranslation"] == true)
                .unwrap();
            assert_eq!(translated["translationSource"], name);
            assert_eq!(translated["translationTrack"], 2);
            let invalid = history::export(
                &queue,
                vec![source],
                false,
                Some(0),
                None,
                &translator,
                cancel,
                |_| {},
            )
            .await;
            assert!(invalid.files.is_empty());
            assert!(invalid.results[0]
                .error
                .as_deref()
                .unwrap()
                .contains("文字的字幕轨"));
            assert_eq!(fs::read(&video).unwrap(), original);
        });
    }

    #[test]
    fn transcription_source_tracks_the_exact_file_after_reopening() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let id = queue.snapshot().tasks[0].id.clone();
        let folder = published_dir(&queue.snapshot().tasks[0]);
        fs::create_dir_all(&folder).unwrap();
        let source = folder.join("采访第二段.mp4");
        let version = folder.join("采访第二段 - 转写.srt");
        fs::write(folder.join("采访第一段.mp4"), b"first segment").unwrap();
        fs::write(&source, b"second segment").unwrap();
        fs::write(&version, b"second segment captions").unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].status = Status::Done;
            next.tasks[0].output_path = Some(folder.to_string_lossy().into_owned());
            next.tasks[0].media_files = vec!["采访第一段.mp4".into(), "采访第二段.mp4".into()];
            runtime.commit(next).unwrap();
        }
        let stamp =
            crate::automatic_transcription::SourceStamp::from_metadata(&source.metadata().unwrap());
        let captions = "采访第二段 - 转写.srt";
        queue
            .record_transcription_files(
                &id,
                crate::model::TranscriptionSource {
                    name: "采访第二段.mp4".into(),
                    stamp,
                    audio_stream: Some(2),
                },
                &source,
                &[&version],
                false,
                None,
            )
            .unwrap();
        drop(queue);
        let queue = paused_queue(root.path());
        let task = queue.finished_task(&id).unwrap();
        let verify = crate::output_inventory::transcription_clip_source;
        assert_eq!(verify(&task, captions, "采访第二段.mp4").unwrap(), source);
        assert_eq!(task.transcription_sources[captions].audio_stream, Some(2));
        let inventory = json!(crate::output_inventory::inventory(&task).unwrap());
        let origin = inventory["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == captions)
            .unwrap();
        assert_eq!(origin["transcriptionOrigin"]["audioStream"], 2);
        assert!(verify(&task, captions, "采访第一段.mp4").is_err());
        assert!(task.automatic_transcription_checkpoints.is_empty());
        let mut legacy = task.clone();
        legacy.transcription_sources.clear();
        assert!(verify(&legacy, captions, "采访第二段.mp4").is_err());
        fs::write(&source, b"replacement segment with different size").unwrap();
        assert!(verify(&task, captions, "采访第二段.mp4").is_err());
        let inventory = json!(crate::output_inventory::inventory(&task).unwrap());
        let row = inventory["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == captions)
            .unwrap();
        assert_eq!(
            row["transcriptionOrigin"],
            json!({"name": "采访第二段.mp4", "verified": false})
        );
        assert!(version.is_file());
    }

    #[test]
    #[ignore = "requires bundled FFmpeg, a Whisper model and the synthetic speech fixture"]
    fn history_batch_transcription_saves_default_audio_and_keeps_partial_results() {
        use crate::{
            batch_media::{self, Source},
            batch_transcription::{self, ExportOptions},
            transcription::{Format, Language, OutputOptions, TranscriptionSettings},
        };
        use std::process::Command;

        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let required = |name| std::env::var(name).expect(name);
            let resources = PathBuf::from(required("QD_TEST_RESOURCES"));
            let tools = Tools::discover(&resources, temp.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let settings = TranscriptionSettings {
                executable: Some(required("QD_WHISPER_TEST_CLI")),
                model: Some(required("QD_WHISPER_TEST_MODEL")),
                language: Language::En,
                ..Default::default()
            };
            let queue = paused_queue(temp.path());
            queue
                .enqueue((1..=3).map(media).collect(), options(Mode::Video))
                .unwrap();
            let tasks = queue.snapshot().tasks;
            let outputs: Vec<_> = tasks
                .iter()
                .map(|task| published_dir(task).join("课程.mp4"))
                .collect();
            for output in &outputs {
                fs::create_dir_all(output.parent().unwrap()).unwrap();
            }
            let seeded = Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=96x64:r=10:d=5",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=48000:cl=mono:d=5",
                    "-i",
                ])
                .arg(required("QD_WHISPER_TEST_AUDIO"))
                .args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-map",
                    "2:a:0",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac",
                    "-disposition:a:0",
                    "0",
                    "-disposition:a:1",
                    "default",
                ])
                .arg(&outputs[0])
                .output()
                .unwrap();
            assert!(
                seeded.status.success(),
                "{}",
                String::from_utf8_lossy(&seeded.stderr)
            );
            assert!(Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&outputs[0])
                .args(["-map", "0:v:0", "-c", "copy"])
                .arg(&outputs[1])
                .status()
                .unwrap()
                .success());
            fs::copy(&outputs[0], &outputs[2]).unwrap();
            let original = fs::read(&outputs[0]).unwrap();
            {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                for (task, output) in next.tasks.iter_mut().zip(&outputs) {
                    task.status = Status::Done;
                    task.output_path = Some(output.to_string_lossy().into_owned());
                }
                runtime.commit(next).unwrap();
            }
            let sources = || {
                tasks
                    .iter()
                    .map(|task| Source::History {
                        task_id: task.id.clone(),
                        name: "课程.mp4".into(),
                    })
                    .collect()
            };
            let discovery = serde_json::to_value(
                batch_media::discover(&queue, tasks.iter().map(|task| task.id.clone()).collect())
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(discovery["files"].as_array().unwrap().len(), 3);
            assert_eq!(discovery["files"][0]["taskId"], tasks[0].id);
            let local = HashMap::new();
            let options = || ExportOptions {
                destination: Some(temp.path()),
                automatic_completed: None,
                manual_job: None,
                settings: &settings,
                output: OutputOptions {
                    format: Format::Srt,
                    include_transcript: false,
                },
                video: None,
                translator: None,
                audio_stream: None,
                ffmpeg,
                ffprobe,
                local: &local,
            };
            let (_sender, cancel) = watch::channel(false);
            let result = batch_transcription::export(&queue, sources(), options(), cancel, |_| {})
                .await
                .unwrap();
            let directory = PathBuf::from(result.directory.as_deref().unwrap());
            let result = serde_json::to_value(result).unwrap();
            assert_eq!(result["results"][0]["output"], "001 - 课程.srt");
            assert_eq!(result["results"][1]["error"], "成品没有可转写的音轨。");
            assert_eq!(result["results"][2]["output"], "003 - 课程.srt");
            for name in ["001 - 课程.srt", "003 - 课程.srt"] {
                let text = fs::read_to_string(directory.join(name)).unwrap();
                assert!(
                    text.to_lowercase().replace('-', "").contains("subtitle"),
                    "{text}"
                );
            }
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
            assert_eq!(fs::read(&outputs[0]).unwrap(), original);

            let (sender, cancel) = watch::channel(false);
            let partial =
                batch_transcription::export(&queue, sources(), options(), cancel, |update| {
                    if update.finished == 1 && update.stage == batch_transcription::Stage::Inspect {
                        sender.send_replace(true);
                    }
                })
                .await
                .unwrap();
            let directory = PathBuf::from(partial.directory.as_deref().unwrap());
            let partial = serde_json::to_value(partial).unwrap();
            assert_eq!(partial["cancelled"], true);
            assert_eq!(partial["results"].as_array().unwrap().len(), 1);
            assert!(directory.join("001 - 课程.srt").is_file());

            let folder = outputs[0].parent().unwrap();
            let occupied = folder.join("课程 - 转写 - 软字幕.mkv");
            fs::write(&occupied, b"existing version").unwrap();
            let mut request = options();
            request.destination = None;
            request.video = Some(batch_transcription::VideoMode::Soft);
            let (_guard, cancel) = watch::channel(false);
            let stages = Mutex::new(Vec::new());
            let side_by_side = batch_transcription::export(
                &queue,
                vec![sources().remove(0)],
                request,
                cancel,
                |progress| stages.lock().unwrap().push(progress.stage),
            )
            .await
            .unwrap();
            assert!(side_by_side.directory.is_none());
            assert_eq!(
                side_by_side.files,
                [folder.join("课程 - 转写 - 软字幕 (2).mkv")],
                "{}",
                serde_json::to_value(&side_by_side).unwrap()
            );
            for stage in [
                batch_transcription::Stage::Extract,
                batch_transcription::Stage::Recognize,
                batch_transcription::Stage::Save,
            ] {
                assert!(stages.lock().unwrap().contains(&stage));
            }
            assert_eq!(fs::read(&occupied).unwrap(), b"existing version");
            assert_eq!(fs::read(&outputs[0]).unwrap(), original);
            let mut request = options();
            request.destination = None;
            let (_guard, cancel) = watch::channel(false);
            let caption = batch_transcription::export(
                &queue,
                vec![sources().remove(0)],
                request,
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(caption.files, [folder.join("课程 - 转写.srt")]);
            drop(queue);
            let reopened = paused_queue(temp.path());
            let task = reopened.finished_task(&tasks[0].id).unwrap();
            assert_eq!(
                task.transcription_files,
                ["课程 - 转写 - 软字幕 (2).mkv", "课程 - 转写.srt"]
            );
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(&task).unwrap()).unwrap();
            assert!(inventory["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["name"] == task.transcription_files[0]
                    && file["transcription"] == true
                    && file["primary"] == false
                    && file["review"] == "media"
                    && file["transcriptionOrigin"]
                        == json!({"name": "课程.mp4", "verified": true, "video": true})));
            assert_eq!(
                crate::output_inventory::playback_file(&task)
                    .unwrap()
                    .unwrap(),
                outputs[0]
            );
            let original_media = crate::output_inventory::transcription_clip_source(
                &task,
                "课程 - 转写.srt",
                "课程.mp4",
            )
            .unwrap();
            let preview =
                json!(crate::output_inventory::subtitle_preview(&caption.files[0]).unwrap());
            let cue = &preview["cues"][0];
            let range = crate::clips::ClipRange {
                start: cue["startMillis"].as_u64().unwrap() as f64 / 1000.0,
                end: cue["endMillis"].as_u64().unwrap() as f64 / 1000.0,
            };
            let (_guard, cancel) = watch::channel(false);
            let clip = crate::history_clips::export(
                &original_media,
                vec![range],
                crate::history_clips::ExportOptions {
                    destination: temp.path(),
                    content: crate::history_clips::Content::Video(
                        crate::editing_video::ExportFormat::Mp4,
                    ),
                    subtitles: false,
                    transcription: Some(&caption.files[0]),
                    embedded_subtitle: None,
                    ffmpeg,
                    ffprobe,
                },
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(clip.paths.len(), 1, "{}", json!(clip));
            let aligned_caption = clip.paths[0].with_extension("srt");
            let aligned =
                json!(crate::output_inventory::subtitle_preview(&aligned_caption).unwrap());
            assert_eq!(aligned["cues"][0]["startMillis"], 0);
            assert_eq!(aligned["cues"][0]["text"], cue["text"]);
            assert_eq!(
                aligned["cues"][0]["endMillis"],
                cue["endMillis"].as_u64().unwrap() - cue["startMillis"].as_u64().unwrap()
            );
            let media = crate::history_merge::inspect_output(&clip.paths[0], ffprobe)
                .await
                .unwrap();
            let duration = media.duration.unwrap();
            assert!(
                (duration - (range.end - range.start)).abs() < 0.20,
                "{duration}"
            );
            assert_eq!(fs::read(&outputs[0]).unwrap(), original);
            let (discovered, local) =
                batch_media::discover_local(vec![outputs[2].clone()]).unwrap();
            let local_source = discovered.files.into_iter().next().unwrap().source;
            let history_source = sources().remove(0);
            let job_id = Uuid::new_v4();
            let text_output = OutputOptions {
                format: Format::Vtt,
                include_transcript: true,
            };
            let job = manual_transcription::Job::new(
                job_id,
                manual_transcription::Work::Transcription {
                    output: text_output,
                    video: None,
                    translate_to_chinese: false,
                    bilingual: false,
                    audio_stream: None,
                    language: Language::En,
                },
                vec![history_source.clone(), local_source.clone()],
                &local,
                None,
            )
            .unwrap();
            reopened.save_manual_transcription_job(&job).unwrap();
            let export_manual = |job: &manual_transcription::Job| batch_transcription::ManualJob {
                id: job.id,
                completed: job.saved_count(),
            };
            let (stop, cancel) = watch::channel(false);
            let first = batch_transcription::export(
                &reopened,
                job.pending_sources(),
                ExportOptions {
                    destination: None,
                    output: text_output,
                    local: &local,
                    manual_job: Some(export_manual(&job)),
                    ..options()
                },
                cancel,
                |progress| {
                    if progress.finished == 1
                        && progress.stage == batch_transcription::Stage::Inspect
                    {
                        stop.send_replace(true);
                    }
                },
            )
            .await
            .unwrap();
            assert!(first.cancelled);
            assert_eq!(first.files.len(), 2, "{}", json!(first));
            assert_eq!(first.files[0].parent(), outputs[0].parent());
            let preserved = fs::read_to_string(&first.files[0]).unwrap();
            assert!(preserved
                .trim_start_matches('\u{feff}')
                .starts_with("WEBVTT"));
            assert!(preserved.contains(" --> "));
            drop(reopened);

            let reopened = paused_queue(temp.path());
            let records = json!(reopened.list_manual_transcription_jobs().unwrap());
            assert_eq!(records[0]["phase"], "interrupted");
            assert_eq!(
                records[0]["sources"][0]["files"].as_array().unwrap().len(),
                2
            );
            assert_eq!(
                reopened.manual_transcription_file(job_id, 0, 0).unwrap(),
                first.files[0]
            );
            let resumed = reopened.resume_manual_transcription_job(job_id, false).unwrap();
            assert_eq!(resumed.pending_sources(), [local_source.clone()]);
            let retained_files = resumed.local_files();
            let manual_transcription::Work::Transcription {
                output: resumed_output,
                language: Language::En,
                ..
            } = resumed.work
            else {
                panic!("saved transcription options should survive a restart");
            };
            assert!(
                matches!(resumed_output.format, Format::Vtt) && resumed_output.include_transcript
            );
            let disconnected = outputs[2].with_extension("offline");
            fs::rename(&outputs[2], &disconnected).unwrap();
            let (_stop, cancel) = watch::channel(false);
            let failed = batch_transcription::export(
                &reopened,
                resumed.pending_sources(),
                ExportOptions {
                    destination: None,
                    output: resumed_output,
                    local: &retained_files,
                    manual_job: Some(export_manual(&resumed)),
                    ..options()
                },
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            assert!(failed.files.is_empty());
            let missing = failed.results.into_iter().next().unwrap();
            let error = missing.error.unwrap();
            assert!(error.contains("已移动或无法读取"));
            reopened
                .finish_manual_transcription_job(
                    job_id,
                    false,
                    false,
                    None,
                    [(missing.source, error)].into_iter(),
                )
                .unwrap();
            let records = json!(reopened.list_manual_transcription_jobs().unwrap());
            assert_eq!(records[0]["phase"], "failed");
            assert!(records[0]["sources"][1]["error"].is_string());
            let moved_dir = temp.path().join("整理后的采访");
            fs::create_dir(&moved_dir).unwrap();
            let moved = moved_dir.join("已改名的采访.mp4");
            fs::rename(&disconnected, &moved).unwrap();
            let Source::Local { local_id, .. } = local_source else {
                panic!("expected an authorized local file");
            };
            let (_, original_path) = reopened
                .local_manual_transcription_source(job_id, local_id)
                .unwrap();
            assert!(reopened
                .replace_local_manual_transcription_source(
                    job_id,
                    local_id,
                    &original_path,
                    outputs[0].with_extension("unsupported"),
                )
                .is_err());
            reopened
                .replace_local_manual_transcription_source(
                    job_id,
                    local_id,
                    &original_path,
                    moved.clone(),
                )
                .unwrap();
            assert!(reopened
                .replace_local_manual_transcription_source(
                    job_id,
                    local_id,
                    &original_path,
                    moved.clone(),
                )
                .is_err());
            drop(reopened);
            let reopened = paused_queue(temp.path());
            let local_source = Source::Local {
                local_id,
                name: "已改名的采访.mp4".into(),
            };
            assert!(
                json!(reopened.list_manual_transcription_jobs().unwrap())[0]["sources"][1]["error"]
                    .is_null()
            );
            let resumed = reopened.resume_manual_transcription_job(job_id, false).unwrap();
            assert_eq!(resumed.pending_sources(), [local_source.clone()]);
            let retained_files = resumed.local_files();
            assert_eq!(
                retained_files.get(&local_id),
                Some(&moved.canonicalize().unwrap())
            );
            let (_stop, cancel) = watch::channel(false);
            let second = batch_transcription::export(
                &reopened,
                resumed.pending_sources(),
                ExportOptions {
                    destination: None,
                    output: resumed_output,
                    local: &retained_files,
                    manual_job: Some(export_manual(&resumed)),
                    ..options()
                },
                cancel,
                |progress| {
                    assert_eq!((progress.finished, progress.total), (1, 2));
                    assert_eq!(progress.source, local_source);
                },
            )
            .await
            .unwrap();
            assert_eq!(second.files.len(), 2);
            assert_eq!(
                second.files[0].parent().unwrap().canonicalize().unwrap(),
                moved_dir.canonicalize().unwrap()
            );
            reopened
                .finish_manual_transcription_job(job_id, false, false, None, std::iter::empty())
                .unwrap();
            assert_eq!(
                json!(reopened.list_manual_transcription_jobs().unwrap())[0]["phase"],
                "finished"
            );
            assert_eq!(fs::read_to_string(&first.files[0]).unwrap(), preserved);
            assert_eq!(fs::read(&outputs[0]).unwrap(), original);
            assert!(reopened.resume_manual_transcription_job(job_id, false).is_err());
            reopened.remove_manual_transcription_job(job_id).unwrap();
            assert!(reopened
                .list_manual_transcription_jobs()
                .unwrap()
                .is_empty());
            assert!(first
                .files
                .iter()
                .chain(&second.files)
                .all(|path| path.is_file()));
        });
    }

    #[test]
    fn selected_tasks_keep_their_scope_schedule_and_batch_limits_after_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue_items(
                (1..=4).map(media).collect(),
                options(Mode::Video),
                None,
                None,
                false,
                BatchOptions {
                    failure_limit: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        let initial = queue.snapshot();
        let [first, failed, other_failed, last] = initial.tasks.as_slice() else {
            panic!("expected four tasks");
        };
        let batch = first.batch_id.as_ref().unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for task in &mut next.tasks[1..3] {
                task.status = Status::Failed;
                task.error = Some("test failure".into());
                task.rate_limit_retry_used = true;
            }
            next.download_batches.get_mut(batch).unwrap().failures = 1;
            runtime.commit(next).unwrap();
        }
        let scheduled_at = now_seconds() + 3600;
        let targets = [
            first.id.clone(),
            failed.id.clone(),
            first.id.clone(),
            "removed".into(),
        ];
        let result = queue
            .apply_selection(
                &targets,
                serde_json::from_value(json!({
                    "kind": "schedule", "scheduledAt": scheduled_at,
                }))
                .unwrap(),
            )
            .unwrap();
        assert_eq!((result.applied, result.skipped), (1, 2));
        assert!(queue
            .apply_selection(&targets, SelectionAction::Schedule { scheduled_at: 1 })
            .is_err());
        let result = queue
            .apply_selection(&targets, SelectionAction::Pause)
            .unwrap();
        assert_eq!((result.applied, result.skipped), (1, 2));
        let result = queue
            .apply_selection(&targets, SelectionAction::Retry)
            .unwrap();
        assert_eq!((result.applied, result.skipped), (1, 2));
        drop(queue);

        let queue = paused_queue(temp.path());
        let saved = queue.snapshot();
        assert_eq!(saved.tasks[0].status, Status::Paused);
        assert_eq!(saved.tasks[0].scheduled_at, Some(scheduled_at));
        assert_eq!(saved.tasks[1].status, Status::Waiting);
        assert_eq!(saved.tasks[1].error, None);
        assert!(!saved.tasks[1].rate_limit_retry_used);
        assert_eq!(saved.tasks[2].id, other_failed.id);
        assert_eq!(saved.tasks[2].status, Status::Failed);
        assert!(saved.tasks[2].rate_limit_retry_used);
        assert_eq!(saved.tasks[3].id, last.id);
        assert_eq!(saved.tasks[3].scheduled_at, None);
        assert!(saved.download_batches[batch].stopped());
        assert_eq!(
            queue
                .apply_selection(&targets, SelectionAction::Resume)
                .unwrap()
                .applied,
            1
        );
        assert_eq!(
            queue
                .apply_selection(&targets, SelectionAction::ClearSchedule)
                .unwrap()
                .applied,
            1
        );
        let after = queue.snapshot();
        assert_eq!(after.tasks[0].status, Status::Waiting);
        assert_eq!(after.tasks[0].scheduled_at, None);
        assert_eq!(after.download_batches[batch].failures, 1);
    }

    #[test]
    fn prioritizing_waiting_tasks_keeps_order_and_skips_held_tasks() {
        let directory = tempfile::tempdir().unwrap();
        let queue = paused_queue(directory.path());
        queue
            .enqueue((1..=11).map(media).collect(), options(Mode::Video))
            .unwrap();
        let (original, scheduled_at, limited_until) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let now = now_seconds();
            let scheduled_at = now + 600;
            next.tasks[0].status = Status::Paused;
            next.tasks[3].scheduled_at = Some(scheduled_at);
            next.tasks[5].waiting_for_destination = true;
            next.tasks[6].batch_id = Some("ordered".into());
            next.tasks[7].batch_id = Some("stopped".into());
            next.tasks[8].batch_merge = Some(crate::model::BatchMerge {
                mode: crate::history_merge::MergeMode::Compatible,
                inputs: vec![next.tasks[1].id.clone()],
            });
            next.tasks[9].network_retry =
                crate::network_retry::Retry::next(None, crate::network_retry::Reason::Timeout, now);
            next.tasks[10].item.url = "https://limited.example.test/video".into();
            let limited_until =
                site_limits::record(&mut next.site_limits, "limited.example.test", now);
            next.download_batches.insert(
                "ordered".into(),
                DownloadBatch {
                    stop_on_archive: true,
                    ..Default::default()
                },
            );
            next.download_batches.insert(
                "stopped".into(),
                DownloadBatch {
                    failure_limit: Some(1),
                    failures: 1,
                    ..Default::default()
                },
            );
            let original = next.tasks.clone();
            runtime.commit(next).unwrap();
            (original, scheduled_at, limited_until)
        };
        let staging = staging_dir(&original[4]);
        fs::create_dir_all(&staging).unwrap();
        let partial = staging.join("already-downloaded.mp4.part");
        fs::write(&partial, b"fixture partial").unwrap();
        let targets: Vec<_> = [10, 9, 8, 7, 6, 5, 4, 3, 2, 2, 0]
            .into_iter()
            .map(|index| original[index].id.clone())
            .chain(["removed".into()])
            .collect();
        let result = queue
            .apply_selection(
                &targets,
                serde_json::from_value(json!({"kind": "prioritize"})).unwrap(),
            )
            .unwrap();
        assert_eq!((result.applied, result.skipped), (2, 9));
        let expected = [0, 2, 4, 1, 3, 5, 6, 7, 8, 9, 10].map(|index| original[index].id.as_str());
        let prioritized = queue.snapshot();
        assert_eq!(
            prioritized
                .tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        drop(queue);

        let saved = paused_queue(directory.path()).snapshot();
        assert_eq!(
            saved
                .tasks
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(saved.tasks[4].scheduled_at, Some(scheduled_at));
        assert_eq!(saved.tasks[9].network_retry, original[9].network_retry);
        assert_eq!(
            saved.site_limits["limited.example.test"].until,
            limited_until
        );
        assert!(saved.download_batches["ordered"].keeps_order());
        assert!(saved.download_batches["stopped"].stopped());
        assert_eq!(staging_dir(&saved.tasks[2]), staging);
        assert_eq!(fs::read(partial).unwrap(), b"fixture partial");
    }

    #[test]
    fn pausing_one_waiting_task_preserves_its_schedule_and_partial_download() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue(vec![media(1), media(2)], options(Mode::Video))
            .unwrap();
        let scheduled_at = now_seconds() + 3600;
        let (id, partial) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            task.scheduled_at = Some(scheduled_at);
            task.progress = Some(37.0);
            task.download_step = Some(DownloadStep {
                kind: DownloadStepKind::Audio,
                track: Some(crate::model::TrackPosition { index: 2, total: 2 }),
            });
            let staging = staging_dir(task);
            fs::create_dir_all(&staging).unwrap();
            let partial = staging.join("episode.mp4.part");
            fs::write(&partial, b"retained download").unwrap();
            let id = task.id.clone();
            runtime.commit(next).unwrap();
            (id, partial)
        };
        queue.action(&id, "pause").unwrap();
        drop(queue);

        let queue = paused_queue(temp.path());
        let saved = queue.snapshot();
        assert!(saved.paused);
        assert_eq!(saved.tasks[0].id, id);
        assert_eq!(saved.tasks[0].status, Status::Paused);
        assert_eq!(saved.tasks[1].status, Status::Waiting);
        queue.action(&id, "resume").unwrap();

        let resumed = queue.snapshot();
        assert!(resumed.paused);
        assert_eq!(resumed.tasks[0].id, id);
        assert_eq!(resumed.tasks[0].status, Status::Waiting);
        assert_eq!(resumed.tasks[0].scheduled_at, Some(scheduled_at));
        assert_eq!(resumed.tasks[0].progress, Some(37.0));
        assert_eq!(resumed.tasks[0].download_step.unwrap().kind, DownloadStepKind::Audio);
        assert_eq!(resumed.tasks[1].id, saved.tasks[1].id);
        assert_eq!(fs::read(partial).unwrap(), b"retained download");
    }

    #[test]
    fn selection_pause_signals_only_selected_transfers_and_keeps_live_recording() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue((1..=4).map(media).collect(), options(Mode::Video))
            .unwrap();
        let mut signals = Vec::new();
        let ids = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[1].options.record_live = true;
            next.tasks[2].status = Status::Processing;
            for task in &mut next.tasks {
                if task.status == Status::Waiting {
                    task.status = Status::Downloading;
                }
                let (cancel, signal) = watch::channel(false);
                runtime.workers.insert(
                    task.id.clone(),
                    Worker {
                        cancel,
                        finish_recording: watch::channel(false).0,
                        trace: TraceBuilder::default(),
                        site: None,
                        recovery_deadline: None,
                        network_failure: None,
                        next_live_check_at: None,
                    },
                );
                signals.push(signal);
            }
            let ids: Vec<_> = next.tasks.iter().map(|task| task.id.clone()).collect();
            runtime.commit(next).unwrap();
            ids
        };
        let result = queue
            .apply_selection(&ids[..3], SelectionAction::Pause)
            .unwrap();
        assert_eq!((result.applied, result.skipped), (1, 2));
        let statuses: Vec<_> = queue
            .snapshot()
            .tasks
            .iter()
            .map(|task| task.status)
            .collect();
        assert_eq!(
            statuses,
            [
                Status::Paused,
                Status::Downloading,
                Status::Processing,
                Status::Downloading
            ]
        );
        assert_eq!(
            signals
                .iter()
                .map(|signal| *signal.borrow())
                .collect::<Vec<_>>(),
            [true, false, false, false]
        );
    }

    #[test]
    fn a_manual_destination_is_saved_and_used_for_duplicate_checks() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let mut settings = queue.settings();
        settings.folder_by = FolderBy::Author;
        queue.save_settings(settings.clone()).unwrap();
        let destination = temp.path().join("旅行素材 (2026)");
        fs::create_dir(&destination).unwrap();
        let item = media(1);
        let recipe = options(Mode::Video);
        let added = queue
            .enqueue_to(vec![item.clone()], recipe.clone(), &destination, false)
            .unwrap();
        assert_eq!(added.added, 1);
        assert_eq!(
            queue.snapshot().tasks[0].destination,
            destination.to_str().unwrap()
        );
        assert_eq!(queue.settings().destination, settings.destination);
        drop(queue);

        let queue = paused_queue(temp.path());
        let same_location = destination.join(".");
        let repeated = queue
            .enqueue_to(vec![item.clone()], recipe.clone(), &same_location, false)
            .unwrap();
        assert_eq!(repeated.added, 0);
        assert_eq!(repeated.skipped.len(), 1);
        let again = queue
            .enqueue_to(
                repeated.skipped.into_iter().map(|row| row.item).collect(),
                recipe.clone(),
                &destination,
                true,
            )
            .unwrap();
        assert_eq!(again.added, 1);

        let normal = queue.enqueue(vec![item], recipe).unwrap();
        assert_eq!(normal.added, 1);
        let snapshot = queue.snapshot();
        assert_eq!(Path::new(&snapshot.tasks[1].destination), destination);
        assert_ne!(
            published_dir(&snapshot.tasks[0]),
            published_dir(&snapshot.tasks[1])
        );
        assert!(Path::new(&snapshot.tasks[2].destination).ends_with("A_B"));
    }

    #[test]
    fn rejected_manual_destinations_do_not_create_paths_or_enqueue_tasks() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let missing = temp.path().join("absent");
        let file = temp.path().join("material.mp4");
        fs::write(&file, b"existing contents").unwrap();
        for path in [Path::new("relative"), missing.as_path(), file.as_path()] {
            let result = queue.enqueue_to(vec![media(1)], options(Mode::Video), path, false);
            assert!(result.is_err());
        }
        assert!(!missing.exists());
        assert_eq!(fs::read(file).unwrap(), b"existing contents");
        assert!(queue.snapshot().tasks.is_empty());
    }

    #[test]
    fn equivalent_recipes_are_skipped_and_changed_clips_formats_and_indices_are_added() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let source = media(1);
        let mut recipe = options(Mode::Video);
        recipe.advanced.format_selector = Some("bv+ba/b".into());
        let first = queue.enqueue(vec![source.clone()], recipe.clone()).unwrap();
        assert_eq!(first.added, 1);

        let mut equivalent = recipe.clone();
        equivalent.bitrate = 256;
        equivalent.quality = Some(720);
        equivalent.pack_description = false;
        equivalent.subtitle_language = Some("en".into());
        equivalent.advanced.format_selector = Some(" bv+ba/b ".into());
        let mixed = queue
            .enqueue(vec![source.clone(), media(2)], equivalent)
            .unwrap();
        assert_eq!(mixed.added, 1);
        assert_eq!(mixed.skipped[0].item.identity(), source.identity());

        let mut clip = recipe.clone();
        clip.start = Some(0.0);
        clip.end = Some(10.0);
        assert_eq!(queue.enqueue(vec![source.clone()], clip).unwrap().added, 1);

        recipe.container = "mkv".into();
        assert_eq!(
            queue
                .enqueue(vec![source.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        recipe.advanced.embed_metadata = true;
        assert_eq!(
            queue
                .enqueue(vec![source.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );

        let mut first_part = source.clone();
        first_part.playlist_index = Some(1);
        let mut next_part = source;
        next_part.playlist_index = Some(2);
        let parts = queue
            .enqueue(vec![first_part.clone(), next_part], recipe.clone())
            .unwrap();
        assert_eq!(parts.added, 2);
        assert_eq!(
            queue
                .enqueue(vec![first_part], recipe)
                .unwrap()
                .skipped
                .len(),
            1
        );
    }

    #[test]
    fn legacy_subtitle_languages_match_explicit_choices_with_the_same_origin() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let mut item = media(1);
        item.subtitles = vec![Subtitle {
            id: "en".into(),
            label: "English".into(),
            automatic: false,
            formats: Vec::new(),
        }];
        let mut legacy = options(Mode::Subs);
        legacy.subtitle_language = Some("en".into());
        assert_eq!(queue.enqueue(vec![item.clone()], legacy).unwrap().added, 1);

        let mut explicit = options(Mode::Subs);
        explicit.subtitle_tracks = vec![SubtitleChoice {
            id: "en".into(),
            automatic: false,
        }];
        let same = queue.enqueue(vec![item.clone()], explicit.clone()).unwrap();
        assert_eq!(same.added, 0);
        assert_eq!(same.skipped.len(), 1);

        explicit.subtitle_tracks[0].automatic = true;
        assert_eq!(queue.enqueue(vec![item], explicit).unwrap().added, 1);
    }

    #[test]
    fn completed_downloads_are_skipped_while_their_output_exists_and_can_be_saved_again() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let item = media(1);
        let recipe = options(Mode::Video);
        queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
        let finish = |queue: &Queue, index, contents: &[u8], skipped_fragments| {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task: &mut Task = &mut next.tasks[index];
            let staging = staging_dir(task);
            fs::create_dir_all(&staging).unwrap();
            fs::write(staging.join("episode.mp4"), contents).unwrap();
            let output = publish(task).unwrap();
            task.status = Status::Done;
            task.skipped_fragments = skipped_fragments;
            task.output_path = Some(output.to_string_lossy().into_owned());
            runtime.commit(next).unwrap();
            output
        };
        let original = finish(&queue, 0, b"original output", true);
        drop(queue);

        let queue = paused_queue(temp.path());
        let repeated = queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
        assert_eq!(repeated.added, 0);
        assert_eq!(repeated.skipped.len(), 1);
        assert_eq!(
            repeated.skipped[0].existing_task_id,
            queue.snapshot().tasks[0].id
        );
        let repeat_items =
            serde_json::from_value(serde_json::to_value(repeated.skipped).unwrap()).unwrap();
        assert_eq!(
            queue
                .enqueue_again(repeat_items, recipe.clone())
                .unwrap()
                .added,
            1
        );
        let duplicate = finish(&queue, 1, b"new output", false);
        assert_ne!(original, duplicate);
        assert_eq!(fs::read(&original).unwrap(), b"original output");
        assert_eq!(fs::read(&duplicate).unwrap(), b"new output");

        let tasks = queue.snapshot().tasks;
        let preview = || {
            queue
                .preview_enqueue(vec![item.clone()], recipe.clone(), None, None)
                .unwrap()
        };
        let preferred = preview();
        assert_eq!(
            preferred.rows[0].existing_task_id.as_deref(),
            Some(tasks[1].id.as_str())
        );
        assert!(!preferred.rows[0].existing_task_skipped_fragments);
        fs::remove_file(duplicate).unwrap();
        let fallback = preview();
        assert_eq!(
            fallback.rows[0].existing_task_id.as_deref(),
            Some(tasks[0].id.as_str())
        );
        assert!(fallback.rows[0].existing_task_skipped_fragments);

        fs::remove_file(original).unwrap();
        let preview = queue
            .preview_enqueue(vec![item.clone()], recipe.clone(), None, None)
            .unwrap();
        assert!(preview.rows[0].existing_task_id.is_none());
        assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
    }

    #[test]
    fn live_recordings_and_distinct_destinations_can_be_added() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let mut item = media(1);
        let recipe = options(Mode::Video);
        queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            let directory = published_dir(task);
            fs::create_dir_all(&directory).unwrap();
            let output = directory.join("episode.mp4");
            fs::write(&output, b"recorded output").unwrap();
            task.status = Status::Done;
            task.output_path = Some(output.to_string_lossy().into_owned());
            runtime.commit(next).unwrap();
        }
        item.live_status = Some("is_live".into());
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .added,
            0
        );

        let mut settings = queue.settings();
        settings.folder_by = FolderBy::Author;
        queue.save_settings(settings).unwrap();
        assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
    }

    #[test]
    fn subscription_tasks_keep_shared_origins_across_reopen_retries_and_removal() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let database = root.path().join("queue.sqlite3");
        let settings = queue.settings();
        let tools = queue.tools.clone();
        let recipe = options(Mode::Video);
        queue
            .enqueue(vec![media(1), media(3)], recipe.clone())
            .unwrap();
        let (completed_id, unrelated_id) = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let output = published_dir(&next.tasks[0]);
            fs::create_dir_all(&output).unwrap();
            let file = output.join("episode.mp4");
            fs::write(&file, b"existing source media").unwrap();
            next.tasks[0].status = Status::Done;
            next.tasks[0].output_path = Some(file.to_string_lossy().into_owned());
            let ids = (next.tasks[0].id.clone(), next.tasks[1].id.clone());
            runtime.commit(next).unwrap();
            ids
        };
        let subscribe = |name: &str, path| {
            queue
                .add_subscription(NewSubscription {
                    destination: Default::default(),
                    name: name.into(),
                    url: format!("https://example.test/{path}"),
                    interval_minutes: 30,
                    download_existing: true,
                    options: recipe.clone(),
                    rules: SubscriptionRules::default(),
                })
                .unwrap()
        };
        let first = subscribe("纪录片", "first");
        let second = subscribe("访谈", "second");
        let check = |queue: &Queue, id, items| {
            queue
                .finish_subscription(
                    id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items,
                            warnings: Vec::new(),
                        },
                        SubscriptionScanEnd::SourceEnd,
                    )),
                    None,
                    chrono::Utc::now().date_naive(),
                )
                .unwrap();
        };
        check(&queue, &first, vec![media(1), media(2)]);
        check(&queue, &second, vec![media(2)]);
        let summaries = queue.subscriptions();
        assert_eq!((summaries[0].last_added, summaries[0].last_reused), (1, 1));
        assert_eq!((summaries[1].last_added, summaries[1].last_reused), (0, 1));
        check(&queue, &second, vec![media(2)]);
        assert_eq!(queue.subscriptions()[1].last_reused, 0);
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        let tasks = queue.snapshot().tasks;
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].id, completed_id);
        assert!(tasks[0].belongs_to_subscription(&first));
        assert_eq!(tasks[1].id, unrelated_id);
        assert!(tasks[1].subscription_origins.is_empty());
        assert_eq!(
            tasks[2]
                .subscription_origins
                .iter()
                .map(|origin| origin.name.as_str())
                .collect::<Vec<_>>(),
            ["纪录片", "访谈"]
        );
        let shared_id = tasks[2].id.clone();
        let fail = |ids: &[&str]| {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for task in next
                .tasks
                .iter_mut()
                .filter(|task| ids.contains(&task.id.as_str()))
            {
                task.status = Status::Failed;
            }
            runtime.commit(next).unwrap();
        };
        fail(&[&shared_id, &unrelated_id]);
        assert_eq!(queue.retry_failed(Some(&first)).unwrap(), 1);
        assert_eq!(queue.snapshot().tasks[1].status, Status::Failed);
        assert_eq!(queue.snapshot().tasks[2].status, Status::Waiting);
        fail(&[&shared_id]);
        let mut edited = recipe;
        edited.quality = Some(720);
        let retry = queue
            .retry_with_options(&shared_id, media(2), edited, None, false, None)
            .unwrap();
        assert_ne!(retry, shared_id);
        queue.subscription_action(&first, "remove").unwrap();
        let tasks = queue.snapshot().tasks;
        assert!(tasks[0].belongs_to_subscription(&first));
        assert_eq!(tasks[2].id, retry);
        assert!(
            tasks[2].belongs_to_subscription(&first) && tasks[2].belongs_to_subscription(&second)
        );
        assert_eq!(queue.subscriptions().len(), 1);
    }

    #[test]
    fn subscription_rechecks_new_media_below_engagement_minimum_without_revisiting_the_baseline() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let tools = queue.tools.clone();
        let id = queue
            .add_subscription(NewSubscription {
                name: "互动订阅".into(),
                url: "https://example.com/engagement".into(),
                interval_minutes: 30,
                download_existing: false,
                destination: Default::default(),
                options: options(Mode::Video),
                rules: SubscriptionRules {
                    include_unknown: true,
                    metadata: crate::media_metadata::MediaMetadataRules {
                        min_likes: Some(10),
                        max_comments: Some(12),
                        license_contains: Some("cc by".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            })
            .unwrap();
        let episode = |number, likes, comments, license: Option<&str>| MediaItem {
            like_count: Some(likes),
            comment_count: comments,
            license: license.map(str::to_owned),
            ..media(number)
        };
        let scan = |queue: &Queue, items| {
            queue
                .finish_subscription(
                    &id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items,
                            warnings: Vec::new(),
                        },
                        SubscriptionScanEnd::SourceEnd,
                    )),
                    None,
                    chrono::NaiveDate::from_ymd_opt(2026, 11, 21).unwrap(),
                )
                .unwrap()
        };
        scan(&queue, vec![episode(1, 0, None, Some("CC BY 4.0"))]);
        scan(
            &queue,
            vec![
                episode(2, 9, Some(12), Some("CC BY 4.0")),
                episode(3, 15, Some(1), None),
                episode(4, 9, Some(13), Some("CC BY 4.0")),
            ],
        );
        let snapshot = queue.snapshot();
        assert!(snapshot.tasks.is_empty());
        let known = &snapshot.subscriptions[0].known_urls;
        assert_eq!(snapshot.subscriptions[0].last_below_engagement, 1);
        assert!(known.contains(&media(1).identity()));
        assert!(!known.contains(&media(2).identity()));
        assert!(known.contains(&media(3).identity()) && known.contains(&media(4).identity()));
        let runs = serde_json::to_value(queue.subscription_runs(&id).unwrap()).unwrap();
        let run_id = runs[0]["id"].as_i64().unwrap();
        let decisions =
            serde_json::to_value(queue.subscription_run_rows(&id, run_id).unwrap()).unwrap();
        assert_eq!(decisions[0]["action"], "waitEngagement");
        assert_eq!(decisions[0]["reason"], "点赞量尚未达到 10");
        assert_eq!(decisions[1]["reason"], "来源未提供筛选所需的许可标注");
        assert_eq!(decisions[2]["reason"], "评论量超过 12");
        drop(queue);
        let queue = Queue::open(&temp.path().join("queue.sqlite3"), settings, tools).unwrap();
        let recovered = episode(2, 10, Some(12), Some("CC BY 4.0"));
        scan(
            &queue,
            vec![
                episode(1, 20, None, Some("CC BY 4.0")),
                recovered.clone(),
                recovered,
            ],
        );
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.len(), 1);
        assert_eq!(snapshot.tasks[0].item.identity(), media(2).identity());
        assert_eq!(snapshot.subscriptions[0].rules.metadata.min_likes, Some(10));
        assert_eq!(snapshot.subscriptions[0].last_added, 1);
    }

    #[test]
    fn subscription_recent_days_roll_forward_and_revisit_future_dates_after_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let tools = queue.tools.clone();
        let id = queue
            .add_subscription(NewSubscription {
                destination: Default::default(),
                name: "Rolling subscription".into(),
                url: "https://example.com/recent".into(),
                interval_minutes: 30,
                download_existing: true,
                options: options(Mode::Video),
                rules: SubscriptionRules {
                    recent_days: Some(2),
                    ..Default::default()
                },
            })
            .unwrap();
        let episode = |number, published: Option<&str>| MediaItem {
            published_on: published.map(str::to_owned),
            ..media(number)
        };
        let episodes = || {
            vec![
                episode(1, Some("2024-02-28")),
                episode(2, Some("2024-02-29")),
                episode(3, Some("2024-03-01")),
                episode(4, Some("2024-03-02")),
                episode(4, Some("2024-03-02")),
                episode(5, None),
            ]
        };
        let scan = |queue: &Queue, day| {
            queue
                .finish_subscription(
                    &id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items: episodes(),
                            warnings: Vec::new(),
                        },
                        SubscriptionScanEnd::SourceEnd,
                    )),
                    None,
                    chrono::NaiveDate::from_ymd_opt(2024, 3, day).unwrap(),
                )
                .unwrap();
            queue.snapshot()
        };
        let first = scan(&queue, 1);
        assert_eq!(
            first
                .tasks
                .iter()
                .map(|task| task.item.url.clone())
                .collect::<Vec<_>>(),
            [media(2).url, media(3).url]
        );
        assert_eq!(first.subscriptions[0].last_filtered, 3);
        assert!(!first.subscriptions[0]
            .known_urls
            .contains(&media(4).identity()));
        let runs = serde_json::to_value(queue.subscription_runs(&id).unwrap()).unwrap();
        let run_id = runs[0]["id"].as_i64().unwrap();
        let decisions =
            serde_json::to_value(queue.subscription_run_rows(&id, run_id).unwrap()).unwrap();
        let decisions = decisions.as_array().unwrap();
        assert!(decisions
            .iter()
            .any(|row| row["action"] == "waitPublication"
                && row["reason"] == "发布日期在本次检查日期之后"));
        assert!(decisions
            .iter()
            .any(|row| row["action"] == "skipRules"
                && row["reason"] == "来源未提供筛选所需的发布日期"));
        let exported = temp.path().join("subscriptions.json");
        fs::write(
            &exported,
            crate::subscription_file::encode(&[&first.subscriptions[0]], true).unwrap(),
        )
        .unwrap();
        assert_eq!(
            crate::subscription_file::read_import(&exported).unwrap().1[0]
                .rules
                .recent_days,
            Some(2)
        );
        drop(queue);

        let queue = Queue::open(&temp.path().join("queue.sqlite3"), settings, tools).unwrap();
        let second = scan(&queue, 2);
        assert_eq!(second.subscriptions[0].last_added, 1);
        assert_eq!(second.tasks.len(), 3);
        assert_eq!(second.tasks[2].item.url, media(4).url);
        assert_eq!(scan(&queue, 2).subscriptions[0].last_added, 0);
    }

    #[test]
    fn subscriptions_keep_the_first_baseline_and_queue_each_new_item_once() {
        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let tools = Tools::discover(temp.path(), temp.path().join("cache"));
        let settings = Settings {
            destination: temp.path().join("Downloads").to_str().unwrap().into(),
            concurrency: 2,
            folder_by: FolderBy::Author,
            transcription: Default::default(),
            connection: Default::default(),
        };
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let id = queue
            .add_subscription(NewSubscription {
                destination: Default::default(),
                name: "Test collection".into(),
                url: "https://example.com/playlist".into(),
                interval_minutes: 30,
                download_existing: false,
                options: options(Mode::Video),
                rules: SubscriptionRules::default(),
            })
            .unwrap();
        let check = |queue: &Queue, episodes, end| {
            queue
                .finish_subscription(
                    &id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items: episodes,
                            warnings: Vec::new(),
                        },
                        end,
                    )),
                    None,
                    chrono::Utc::now().date_naive(),
                )
                .unwrap();
        };
        check(&queue, vec![media(1)], SubscriptionScanEnd::Incomplete);
        assert!(!queue.subscriptions()[0].initialized);
        assert!(queue.snapshot().tasks.is_empty());
        check(
            &queue,
            vec![media(4), media(1)],
            SubscriptionScanEnd::SourceEnd,
        );
        assert!(queue.snapshot().tasks.is_empty());
        assert!(queue.subscriptions()[0].initialized);
        assert!(queue.subscriptions()[0].supports_audio_preference);
        queue
            .update_subscription_audio_preference(
                &id,
                AudioPreference {
                    languages: vec!["FRE_ca".into()],
                    fallback: crate::model::audio_preference::Fallback::Required,
                    channels: Some(2),
                },
            )
            .unwrap();
        assert!(queue.subscriptions()[0].initialized);

        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        check(
            &queue,
            vec![media(2), media(1), media(2)],
            SubscriptionScanEnd::SourceEnd,
        );
        check(
            &queue,
            vec![media(1), media(2)],
            SubscriptionScanEnd::SourceEnd,
        );
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.len(), 1);
        assert_eq!(snapshot.tasks[0].item.url, media(2).url);
        assert!(Path::new(&snapshot.tasks[0].destination).ends_with("A_B"));
        assert_eq!(snapshot.tasks[0].status, Status::Waiting);
        assert_eq!(
            snapshot.tasks[0].options.audio_preference.languages,
            ["fr-ca"]
        );
        assert_eq!(
            snapshot.tasks[0].options.audio_preference.fallback,
            crate::model::audio_preference::Fallback::Required
        );
        assert_eq!(snapshot.tasks[0].options.audio_preference.channels, Some(2));

        queue.subscription_action(&id, "disable").unwrap();
        check(&queue, vec![media(3)], SubscriptionScanEnd::SourceEnd);
        assert_eq!(queue.snapshot().tasks.len(), 1);
    }

    #[test]
    #[cfg(unix)]
    fn subscription_waits_for_an_off_list_replay_across_restart() {
        use crate::subscriptions::live::Policy;
        use std::os::unix::fs::PermissionsExt;

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let engine = root.path().join("tools/yt-dlp");
            fs::create_dir(engine.parent().unwrap()).unwrap();
            fs::write(
                &engine,
                r#"#!/bin/sh
for target do :; done
folder=$(dirname "$0")
case "$target" in
  https://example.test/channel) cat "$folder/list.json" ;;
  https://example.test/event) cat "$folder/event.json" ;;
  *) exit 2 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(&engine, fs::Permissions::from_mode(0o700)).unwrap();
            let fixture = |file: &str, document: Value| {
                fs::write(engine.parent().unwrap().join(file), document.to_string()).unwrap();
            };
            let playlist = |entry| {
                json!({
                    "_type": "playlist", "id": "Test", "playlist_count": 1,
                    "entries": [entry]
                })
            };
            fixture(
                "list.json",
                playlist(json!({
                    "_type": "url", "id": "event", "url": "https://example.test/event",
                    "title": "下周预告", "live_status": "is_upcoming", "playlist_index": 1
                })),
            );

            let queue = paused_queue(root.path());
            let settings = queue.settings();
            let database = root.path().join("queue.sqlite3");
            let tools = Tools::discover(root.path(), root.path().join("cache"));
            let mut options = options(Mode::Video);
            options.record_live = true;
            options.live_limit_seconds = Some(1800);
            options.advanced.live_from_start = true;
            options.advanced.wait_for_video = Some(20);
            let id = queue
                .add_subscription(NewSubscription {
                    destination: Default::default(),
                    name: "直播归档".into(),
                    url: "https://example.test/channel".into(),
                    interval_minutes: 30,
                    download_existing: false,
                    options,
                    rules: SubscriptionRules {
                        scan_limit: 1,
                        live_policy: Policy::Replay,
                        include_titles: "采访".into(),
                        min_duration: Some(10),
                        ..Default::default()
                    },
                })
                .unwrap();

            queue.check_subscription(id.clone()).await.unwrap();
            let view = &queue.subscriptions()[0];
            assert_eq!(view.waiting_live_count, 1, "{:?}", view.error);
            assert!(view.initialized);
            assert!(queue.snapshot().subscriptions[0].known_urls.is_empty());
            assert!(queue.snapshot().tasks.is_empty());
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            assert_eq!(queue.subscriptions()[0].waiting_live_count, 1);
            fixture(
                "list.json",
                playlist(json!({
                    "_type": "url", "id": "daily", "url": "https://example.test/daily",
                    "title": "每日新闻", "duration": 12, "live_status": "not_live", "playlist_index": 1
                })),
            );
            fixture(
                "event.json",
                json!({
                    "id": "event", "title": "现场采访", "live_status": "post_live"
                }),
            );
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(queue.subscriptions()[0].waiting_live_count, 1);
            assert!(queue.snapshot().tasks.is_empty());
            fixture(
                "event.json",
                json!({
                    "id": "event", "title": "现场采访回放", "duration": 62, "live_status": "was_live",
                    "formats": [{"format_id": "mp4", "ext": "mp4", "vcodec": "avc1", "acodec": "aac"}]
                }),
            );
            queue.check_subscription(id.clone()).await.unwrap();
            let snapshot = queue.snapshot();
            assert_eq!(snapshot.tasks.len(), 1);
            assert_eq!(snapshot.tasks[0].item.title, "现场采访回放");
            assert!(!snapshot.tasks[0].options.record_live);
            assert_eq!(snapshot.tasks[0].options.live_limit_seconds, None);
            assert!(!snapshot.tasks[0].options.advanced.live_from_start);
            assert!(snapshot.tasks[0].options.advanced.wait_for_video.is_none());
            assert_eq!(queue.subscriptions()[0].waiting_live_count, 0);
            assert_eq!(queue.subscriptions()[0].last_scanned, 1);
            queue.check_subscription(id).await.unwrap();
            assert_eq!(queue.snapshot().tasks.len(), 1);
        });
    }

    #[test]
    fn subscribing_on_air_and_excluding_broadcasts_apply_distinct_rules() {
        use crate::subscriptions::live::Policy;

        let mut scheduled = media(1);
        scheduled.live_status = Some("is_upcoming".into());
        let mut existing = options(Mode::Video);
        existing.advanced.wait_for_video = Some(30);
        assert_eq!(
            Policy::OnAir.disposition(&scheduled, &existing),
            LiveDisposition::Ready
        );
        assert_eq!(
            Policy::Replay.disposition(&scheduled, &existing),
            LiveDisposition::Wait
        );

        for (policy, expected) in [(Policy::OnAir, 1), (Policy::Exclude, 0)] {
            let root = tempfile::tempdir().unwrap();
            let queue = paused_queue(root.path());
            let mut recording = options(Mode::Video);
            recording.live_limit_seconds = Some(1800);
            let id = queue
                .add_subscription(NewSubscription {
                    destination: Default::default(),
                    name: "直播".into(),
                    url: "https://example.test/channel".into(),
                    interval_minutes: 30,
                    download_existing: true,
                    options: recording,
                    rules: SubscriptionRules {
                        live_policy: policy,
                        ..Default::default()
                    },
                })
                .unwrap();
            let scan = |status| {
                let mut episode = media(1);
                episode.live_status = Some(status);
                queue
                    .finish_subscription(
                        &id,
                        Ok(SubscriptionScan::new(
                            Analysis {
                                items: vec![episode],
                                warnings: Vec::new(),
                            },
                            SubscriptionScanEnd::SourceEnd,
                        )),
                        None,
                        chrono::Utc::now().date_naive(),
                    )
                    .unwrap();
            };
            scan("is_upcoming".into());
            assert_eq!(queue.subscriptions()[0].waiting_live_count, expected);
            assert!(queue.snapshot().tasks.is_empty());
            scan("is_live".into());
            scan("was_live".into());
            assert_eq!(queue.snapshot().tasks.len(), expected);
            assert_eq!(queue.subscriptions()[0].waiting_live_count, 0);
            if let Some(task) = queue.snapshot().tasks.first() {
                assert_eq!(task.item.live_status.as_deref(), Some("is_live"));
                assert!(crate::live_recording::can_record(&task.options, &task.item));
                assert_eq!(task.options.live_limit_seconds, Some(1800));
            }
        }
    }

    #[test]
    fn waiting_for_a_broadcast_keeps_known_on_demand_items_on_the_regular_download_path() {
        let mut options = DownloadOptions::default();
        options.advanced.wait_for_video = Some(30);
        let mut item = media(1);
        for status in ["not_live", "was_live", "post_live"] {
            item.live_status = Some(status.into());
            assert!(!crate::live_recording::can_record(&options, &item));
            options.record_live = true;
            assert!(crate::live_recording::can_record(&options, &item));
            options.record_live = false;
        }
        for status in [None, Some("is_upcoming"), Some("is_live")] {
            item.live_status = status.map(str::to_owned);
            assert!(crate::live_recording::can_record(&options, &item));
        }
    }

    #[test]
    fn subscription_folders_preserve_destinations_and_recover_an_unavailable_disk() {
        use crate::subscriptions::destination::{Destination, UNAVAILABLE};

        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let tools = Tools::discover(temp.path(), temp.path().join("cache"));
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let custom = temp.path().join("课程磁盘").join("直播课程");
        fs::create_dir_all(&custom).unwrap();
        let id = queue
            .add_subscription(NewSubscription {
                name: "课程/访谈".into(),
                url: "http://127.0.0.1:9/feed".into(),
                interval_minutes: 30,
                download_existing: true,
                options: options(Mode::Video),
                rules: SubscriptionRules::default(),
                destination: Destination::Custom {
                    path: custom.to_string_lossy().into_owned(),
                },
            })
            .unwrap();
        let scan = |queue: &Queue, items| {
            queue
                .finish_subscription(
                    &id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items,
                            warnings: Vec::new(),
                        },
                        SubscriptionScanEnd::SourceEnd,
                    )),
                    None,
                    chrono::Utc::now().date_naive(),
                )
                .unwrap();
        };
        scan(&queue, vec![media(1)]);
        assert_eq!(queue.subscription_folder(&id).unwrap(), custom);
        assert_eq!(
            queue.subscriptions()[0].destination_path,
            custom.to_str().unwrap()
        );
        let file = temp.path().join("export.json");
        let snapshot = queue.snapshot();
        let export = crate::subscription_file::encode(&[&snapshot.subscriptions[0]], true).unwrap();
        assert!(!String::from_utf8_lossy(&export).contains("课程磁盘"));
        fs::write(&file, export).unwrap();
        assert!(matches!(
            crate::subscription_file::read_import(&file).unwrap().1[0].destination,
            Destination::Default
        ));
        drop(queue);

        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let old = queue.snapshot().tasks[0].clone();
        assert!(old.require_existing_destination);
        assert_eq!(Path::new(&old.destination), custom);
        let disconnected = temp.path().join("unmounted");
        fs::rename(custom.parent().unwrap(), &disconnected).unwrap();
        tauri::async_runtime::block_on(queue.check_subscription(id.clone())).unwrap();
        assert_eq!(queue.subscriptions()[0].error.as_deref(), Some(UNAVAILABLE));
        assert_eq!(queue.subscription_folder(&id).unwrap_err(), UNAVAILABLE);
        scan(&queue, vec![media(2), media(1)]);
        let offline = queue.snapshot();
        assert_eq!(offline.tasks.len(), 1);
        assert_eq!(offline.subscriptions[0].checked_keys().count(), 1);
        let checked = offline.subscriptions[0].last_checked_at.unwrap();
        assert!(!offline.subscriptions[0].due(checked + 59));
        assert!(offline.subscriptions[0].due(checked + 60));
        let (_cancel, cancel) = watch::channel(false);
        let (_stop, stop) = watch::channel(false);
        let error = tauri::async_runtime::block_on(tools.download(
            &old,
            &settings,
            cancel,
            stop,
            None,
            |_| {},
        ));
        assert!(matches!(error, Err(error) if error == UNAVAILABLE));
        assert!(!custom.parent().unwrap().exists());

        fs::rename(&disconnected, custom.parent().unwrap()).unwrap();
        scan(&queue, vec![media(2), media(1)]);
        assert_eq!(queue.snapshot().tasks.len(), 2);
        assert!(queue.subscriptions()[0].error.is_none());
        assert_eq!(Path::new(&queue.snapshot().tasks[1].destination), custom);

        queue
            .update_subscription_destination(&id, Destination::BySubscription)
            .unwrap();
        let automatic = queue.subscription_folder(&id).unwrap();
        assert!(automatic.starts_with(Path::new(&settings.destination).join("来源订阅")));
        assert!(automatic
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("课程_访谈 ["));
        scan(&queue, vec![media(3), media(2), media(1)]);
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.len(), 3);
        assert_eq!(Path::new(&snapshot.tasks[0].destination), custom);
        assert_eq!(Path::new(&snapshot.tasks[2].destination), automatic);
        assert!(!snapshot.tasks[2].require_existing_destination);
        fs::write(
            &file,
            crate::subscription_file::encode(&[&snapshot.subscriptions[0]], true).unwrap(),
        )
        .unwrap();
        let imported = crate::subscription_file::read_import(&file).unwrap().1;
        assert!(matches!(
            imported[0].destination,
            Destination::BySubscription
        ));
        assert_eq!(
            imported[0].destination_override(Path::new(&settings.destination)),
            Some(automatic)
        );
    }

    #[test]
    fn subscription_subtitles_preserve_the_baseline_and_apply_to_future_tasks() {
        use crate::{
            model::{audio_preference::Fallback, subtitle_preference::SubtitlePreference},
            subscriptions::subtitles::{Selection, Settings as SubtitleSettings},
        };

        let temp = tempfile::tempdir().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let tools = Tools::discover(temp.path(), temp.path().join("cache"));
        let queue = paused_queue(temp.path());
        let settings = queue.settings();
        let mut recipe = options(Mode::Video);
        recipe.subtitle_tracks = vec![SubtitleChoice {
            id: "fr".into(),
            automatic: false,
        }];
        let id = queue
            .add_subscription(NewSubscription {
                destination: Default::default(),
                name: "课程字幕归档".into(),
                url: "https://example.com/course".into(),
                interval_minutes: 30,
                download_existing: false,
                options: recipe,
                rules: SubscriptionRules::default(),
            })
            .unwrap();
        let check = |queue: &Queue, episodes| {
            queue
                .finish_subscription(
                    &id,
                    Ok(SubscriptionScan::new(
                        Analysis {
                            items: episodes,
                            warnings: Vec::new(),
                        },
                        SubscriptionScanEnd::SourceEnd,
                    )),
                    None,
                    chrono::Utc::now().date_naive(),
                )
                .unwrap();
        };
        check(&queue, vec![media(1)]);
        assert!(queue.snapshot().tasks.is_empty());
        let baseline = queue.subscriptions()[0].last_checked_at;
        let existing = queue.subscriptions()[0].subtitle_settings.clone().unwrap();
        assert!(matches!(
            existing.settings.selection,
            Selection::ExistingTracks
        ));
        assert_eq!(existing.embeddable_formats, ["srt", "vtt"]);
        let existing = SubtitleSettings {
            save_sidecars: true,
            ..existing.settings
        };
        queue
            .update_subscription_subtitles(&id, existing.clone())
            .unwrap();
        assert_eq!(
            queue.snapshot().subscriptions[0].options.subtitle_tracks[0].id,
            "fr"
        );

        let priority = SubtitleSettings {
            save_sidecars: true,
            embed: true,
            format: "vtt".into(),
            selection: Selection::Priority {
                preference: SubtitlePreference {
                    languages: vec!["ZHO".into(), "en_US".into()],
                    fallback: Fallback::Required,
                    mode: crate::model::subtitle_preference::Mode::Each,
                    manual_only: true,
                },
            },
        };
        queue
            .state
            .lock()
            .unwrap()
            .checking_subscriptions
            .insert(id.clone());
        assert!(queue
            .update_subscription_subtitles(&id, priority.clone())
            .is_err());
        queue
            .state
            .lock()
            .unwrap()
            .checking_subscriptions
            .remove(&id);
        let incompatible = SubtitleSettings {
            format: "txt".into(),
            ..priority.clone()
        };
        assert!(queue
            .update_subscription_subtitles(&id, incompatible)
            .is_err());
        assert_eq!(
            queue.snapshot().subscriptions[0].options.subtitle_tracks[0].id,
            "fr"
        );

        queue.update_subscription_subtitles(&id, priority).unwrap();
        assert_eq!(queue.subscriptions()[0].last_checked_at, baseline);
        assert!(queue.subscriptions()[0].initialized);
        let snapshot = queue.snapshot();
        let export = temp.path().join("subscriptions.json");
        fs::write(
            &export,
            crate::subscription_file::encode(&[&snapshot.subscriptions[0]], true).unwrap(),
        )
        .unwrap();
        let imported = crate::subscription_file::read_import(&export).unwrap().1;
        let foreign_settings = imported[0]
            .view(false, None, temp.path())
            .subtitle_settings
            .unwrap();
        assert!(foreign_settings.settings.save_sidecars && foreign_settings.settings.embed);
        assert_eq!(foreign_settings.settings.format, "vtt");
        assert!(
            matches!(foreign_settings.settings.selection, Selection::Priority { preference }
            if preference.languages == ["zh", "en-us"] && preference.manual_only && preference.fallback == Fallback::Required
                && preference.mode == crate::model::subtitle_preference::Mode::Each)
        );
        assert_eq!(imported[0].checked_keys().count(), 1);

        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        check(&queue, vec![media(2), media(1)]);
        let updated = SubtitleSettings {
            save_sidecars: true,
            embed: false,
            format: "srt".into(),
            selection: Selection::AllManual,
        };
        queue.update_subscription_subtitles(&id, updated).unwrap();
        check(&queue, vec![media(3), media(2), media(1)]);
        let tasks = queue.snapshot().tasks;
        assert_eq!(tasks.len(), 2);
        let old = &tasks[0].options;
        assert!(old.include_subtitles && old.advanced.embed_subtitles);
        assert!(old.subtitle_tracks.is_empty() && old.subtitle_language.is_none());
        assert_eq!(old.subtitle_format, "vtt");
        assert_eq!(
            old.subtitle_preference.as_ref().unwrap().languages,
            ["zh", "en-us"]
        );
        assert_eq!(
            old.subtitle_preference.as_ref().unwrap().mode,
            crate::model::subtitle_preference::Mode::Each
        );
        let new = &tasks[1].options;
        assert!(new.include_subtitles && !new.advanced.embed_subtitles);
        assert_eq!(new.subtitle_language.as_deref(), Some("@manual"));
        assert!(new.subtitle_preference.is_none());
    }

    #[test]
    #[ignore = "requires the bundled yt-dlp to probe a loopback RSS source"]
    fn incremental_subscription_checks_reopen_and_recover_delayed_items() {
        use std::{
            io::{BufRead, BufReader, Write},
            net::{SocketAddr, TcpListener, TcpStream},
            thread,
        };

        struct FeedServer(SocketAddr, Option<thread::JoinHandle<()>>);
        impl Drop for FeedServer {
            fn drop(&mut self) {
                let _ = TcpStream::connect(self.0);
                if let Some(thread) = self.1.take() {
                    let _ = thread.join();
                }
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = format!("http://{address}/feed.xml");
        let feed = Arc::new(Mutex::new(String::new()));
        let shared = feed.clone();
        let server = thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut request = String::new();
                {
                    let mut reader = BufReader::new(&mut connection);
                    if reader.read_line(&mut request).unwrap_or(0) == 0 {
                        break;
                    }
                    let mut header = String::new();
                    loop {
                        header.clear();
                        if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                            break;
                        }
                    }
                }
                let (status, body) = if request.starts_with("GET /feed.xml ") {
                    ("200 OK", shared.lock().unwrap().clone())
                } else {
                    ("404 Not Found", String::new())
                };
                let _ = write!(
                    connection,
                    "HTTP/1.1 {status}\r\nContent-Type: application/rss+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let _server = FeedServer(address, Some(server));
        let normal_date = "Mon, 03 Jun 2024 08:00:00 GMT";
        let publish = |episodes: &[(u32, &str, Option<&str>)]| {
            let mut document = format!(
                r#"<?xml version="1.0"?><rss version="2.0"><channel><title>Loopback fixture</title><link>{url}</link><description>Subscription tests</description>"#
            );
            for (id, title, date) in episodes {
                document.push_str(&format!("<item><title>{title} {id}</title>"));
                if let Some(date) = date {
                    document.push_str(&format!("<pubDate>{date}</pubDate>"));
                }
                document.push_str(&format!(
                    r#"<enclosure url="http://{address}/fixture.mp4?episode={id}" type="video/mp4"/></item>"#
                ));
            }
            document.push_str("</channel></rss>");
            *feed.lock().unwrap() = document;
        };

        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let database = temp.path().join("queue.sqlite3");
            let resources = std::env::var_os("QD_TEST_RESOURCES")
                .map_or_else(|| temp.path().to_path_buf(), PathBuf::from);
            let tools = Tools::discover(&resources, temp.path().join("cache"));
            let settings = Settings {
                destination: temp.path().join("downloads").to_string_lossy().into(),
                concurrency: 1,
                connection: crate::connection::Connection {
                    direct: true,
                    ..Default::default()
                },
                transcription: Default::default(),
                folder_by: Default::default(),
            };
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            let rules = SubscriptionRules {
                scan_limit: 20,
                stop_after_known: Some(3),
                include_titles: "Interview".into(),
                published_after: Some("2024-01-01".into()),
                published_before: Some("2024-12-31".into()),
                ..Default::default()
            };
            let id = queue
                .add_subscription(NewSubscription {
                    destination: Default::default(),
                    name: "Loopback feed".into(),
                    url: url.clone(),
                    interval_minutes: 30,
                    download_existing: false,
                    options: options(Mode::Video),
                    rules: rules.clone(),
                })
                .unwrap();
            let outcome = |queue: &Queue| {
                let result = queue.subscriptions().remove(0);
                assert!(result.initialized, "{:?}", result.error);
                (
                    result.last_scan_end,
                    result.last_scanned,
                    result.last_added,
                    result.last_filtered,
                )
            };
            let mut episodes: Vec<_> = (1..=24)
                .rev()
                .map(|id| (id, "Interview", Some(normal_date)))
                .collect();
            publish(&episodes);
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 20, 0, 0)
            );

            let selected = queue.snapshot();
            let file = temp.path().join("subscriptions.json");
            let bytes =
                crate::subscription_file::encode(&[&selected.subscriptions[0]], true).unwrap();
            crate::portable_file::write_json(&file, &bytes, "订阅文件").unwrap();
            let (_, imported) = crate::subscription_file::read_import(&file).unwrap();
            let target_database = temp.path().join("target.sqlite3");
            let target_settings = Settings {
                destination: temp
                    .path()
                    .join("target-downloads")
                    .to_string_lossy()
                    .into_owned(),
                ..settings.clone()
            };
            let target =
                Queue::open(&target_database, target_settings.clone(), tools.clone()).unwrap();
            target.set_paused(true).unwrap();
            let preview =
                serde_json::to_value(target.preview_subscription_file(&imported)).unwrap();
            assert_eq!(preview["rows"][0]["checkedCount"], 20);
            assert!(target.subscriptions().is_empty());
            let committed =
                serde_json::to_value(target.add_subscription_file(imported.clone()).unwrap())
                    .unwrap();
            assert_eq!(committed["added"], 1);
            let duplicate =
                serde_json::to_value(target.add_subscription_file(imported).unwrap()).unwrap();
            assert_eq!(duplicate["added"], 0);
            assert_eq!(duplicate["skipped"], 1);
            assert!(target.due_subscriptions().is_empty());
            drop(target);
            let target = Queue::open(&target_database, target_settings, tools.clone()).unwrap();
            let restored = target.subscriptions().remove(0);
            assert!(!restored.enabled);
            assert_eq!(restored.rules.include_titles, "Interview");
            target.subscription_action(&restored.id, "enable").unwrap();
            target
                .check_subscription(restored.id.clone())
                .await
                .unwrap();
            assert!(target.snapshot().tasks.is_empty());
            assert_eq!(
                outcome(&target),
                (Some(SubscriptionScanEnd::ScanLimit), 20, 0, 0)
            );

            episodes.insert(9, (99, "Interview", Some(normal_date)));
            episodes.splice(
                0..0,
                [
                    (27, "Interview", Some("Wed, 01 Jan 2025 08:00:00 GMT")),
                    (26, "Preview", Some(normal_date)),
                    (25, "Interview", Some(normal_date)),
                ],
            );
            publish(&episodes);
            queue.check_subscription(id.clone()).await.unwrap();
            let shortened = (
                Some(SubscriptionScanEnd::KnownStreak { count: 7 }),
                10,
                1,
                2,
            );
            assert_eq!(outcome(&queue), shortened);
            assert!(queue.snapshot().tasks[0].item.url.ends_with("episode=25"));
            target
                .check_subscription(restored.id.clone())
                .await
                .unwrap();
            assert_eq!(outcome(&target), shortened);
            let target_tasks = target.snapshot().tasks;
            assert_eq!(target_tasks.len(), 1);
            assert!(target_tasks[0].item.url.ends_with("episode=25"));
            assert!(target_tasks[0].destination.ends_with("target-downloads"));
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            assert_eq!(outcome(&queue), shortened);
            queue
                .check_subscription_with_mode(id.clone(), true)
                .await
                .unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 20, 1, 0)
            );
            assert!(queue.snapshot().tasks[1].item.url.ends_with("episode=99"));

            episodes.insert(0, (28, "Interview", None));
            publish(&episodes);
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::Incomplete), 10, 0, 0)
            );
            assert!(queue.subscriptions()[0]
                .error
                .as_ref()
                .unwrap()
                .contains("下次"));
            episodes[0].2 = Some("Wed, 01 Jan 2025 08:00:00 GMT");
            publish(&episodes);
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 20, 0, 1)
            );

            episodes.insert(12, (100, "Interview", Some(normal_date)));
            publish(&episodes);
            queue.state.lock().unwrap().snapshot.subscriptions[0].last_full_scan_at =
                Some(now_seconds() - 24 * 60 * 60);
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 20, 1, 0)
            );
            assert!(queue.snapshot().tasks[2].item.url.ends_with("episode=100"));

            let expanded = SubscriptionRules {
                scan_limit: 22,
                ..rules
            };
            queue
                .update_subscription_rules(&id, expanded.clone(), false)
                .unwrap();
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 22, 0, 0)
            );
            let recheck = SubscriptionRules {
                include_titles: "Preview".into(),
                ..expanded
            };
            queue.update_subscription_rules(&id, recheck, true).unwrap();
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(
                outcome(&queue),
                (Some(SubscriptionScanEnd::ScanLimit), 22, 1, 21)
            );
            assert!(queue.snapshot().tasks[3].item.url.ends_with("episode=26"));
        });
    }

    #[test]
    fn snapshot_poll_sends_live_progress_until_the_queue_changes() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue(vec![media(1), media(2)], options(Mode::Video))
            .unwrap();
        let mut task = queue.snapshot().tasks[0].clone();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].status = Status::Downloading;
            task.status = Status::Downloading;
            runtime.commit(next).unwrap();
            runtime.workers.insert(
                task.id.clone(),
                Worker {
                    cancel: watch::channel(false).0,
                    finish_recording: watch::channel(false).0,
                    trace: TraceBuilder::default(),
                    site: None,
                    recovery_deadline: None,
                    network_failure: None,
                    next_live_check_at: None,
                },
            );
        }
        let (revision, snapshot, updates) = queue.snapshot_update(None);
        assert_eq!(snapshot.unwrap().tasks.len(), 2);
        assert!(updates.is_empty());
        let check_at = now_seconds() + 45;
        queue.progress(&task.id, Update::LiveCheckAt(Some(check_at)));
        let (_, full, _) = queue.snapshot_update(None);
        assert_eq!(full.unwrap().tasks[0].next_live_check_at, Some(check_at));
        assert_eq!(queue.snapshot().tasks[0].next_live_check_at, None);
        let (_, _, progress) = queue.snapshot_update(Some(revision));
        assert_eq!(progress[0].next_live_check_at, Some(check_at));
        queue.progress(&task.id, Update::LiveCheckAt(None));
        let (_, _, progress) = queue.snapshot_update(Some(revision));
        assert_eq!(progress[0].next_live_check_at, None);
        queue.progress(&task.id, Update::LiveCheckAt(Some(check_at + 30)));
        queue.progress(
            &task.id,
            Update::Transfer {
                progress: Some(38.0),
                speed: Some(5_000.0),
                eta: Some(19.0),
                step: Some(DownloadStep {
                    kind: DownloadStepKind::Audio,
                    track: Some(crate::model::TrackPosition { index: 2, total: 2 }),
                }),
            },
        );
        let (current, snapshot, updates) = queue.snapshot_update(Some(revision));
        assert_eq!(current, revision);
        assert!(snapshot.is_none());
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id, task.id);
        assert_eq!(updates[0].progress, Some(38.0));
        let wire = serde_json::to_value(crate::AppSnapshot {
            revision: current,
            queue: snapshot,
            task_progress: updates,
            external_links: None,
        })
        .unwrap();
        assert_eq!(
            wire,
            serde_json::json!({
                "revision": current,
                "taskProgress": [{ "id": task.id, "status": "downloading", "progress": 38.0,
                    "speed": 5000.0, "eta": 19.0,
                    "downloadStep": { "kind": "audio", "track": { "index": 2, "total": 2 } },
                    "recordingSeconds": null, "nextLiveCheckAt": null }],
            })
        );
        queue.progress(&task.id, Update::MergingTracks);
        let (_, _, updates) = queue.snapshot_update(Some(revision));
        assert_eq!(updates[0].status, Status::Processing);
        assert_eq!(updates[0].speed, None);
        assert_eq!(updates[0].download_step.unwrap().kind, DownloadStepKind::Merging);
        queue.progress(&task.id, Update::Processing);
        let (_, _, updates) = queue.snapshot_update(Some(revision));
        assert_eq!(updates[0].download_step, None);
        queue.finish(&task, Err("意外停止".into()), false);
        let (current, snapshot, updates) = queue.snapshot_update(Some(revision));
        assert!(current > revision);
        assert_eq!(snapshot.unwrap().tasks[0].status, Status::Failed);
        assert!(updates.is_empty());
        let (_, snapshot, updates) = queue.snapshot_update(Some(current));
        assert!(snapshot.is_none() && updates.is_empty());
    }

    #[test]
    fn skipped_fragments_survive_resume_until_a_fresh_download() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let task = {
            let mut runtime = queue.state.lock().unwrap();
            runtime.snapshot.tasks[0].status = Status::Downloading;
            let task = runtime.snapshot.tasks[0].clone();
            runtime.workers.insert(
                task.id.clone(),
                Worker {
                    cancel: watch::channel(false).0,
                    finish_recording: watch::channel(false).0,
                    trace: TraceBuilder::default(),
                    site: None,
                    recovery_deadline: None,
                    network_failure: None,
                    next_live_check_at: None,
                },
            );
            task
        };
        queue.progress(&task.id, Update::SourceFragmentsSkipped(true));
        let (revision, snapshot, _) = queue.snapshot_update(None);
        assert!(snapshot.unwrap().tasks[0].skipped_fragments);
        queue.progress(&task.id, Update::SourceFragmentsSkipped(true));
        assert_eq!(queue.snapshot_update(None).0, revision);
        let database = temp.path().join("queue.sqlite3");
        let settings = queue.settings();
        let tools = queue.tools.clone();
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        let mut resumed = queue.snapshot().tasks.remove(0);
        assert!(resumed.skipped_fragments);
        requeue_task(&mut resumed);
        assert!(resumed.skipped_fragments);
        requeue_from_start(&mut resumed, false).unwrap();
        assert!(!resumed.skipped_fragments);
    }

    #[test]
    fn failed_task_diagnostics_are_safe_in_sqlite_and_survive_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
        let task = {
            let mut runtime = queue.state.lock().unwrap();
            let task = &mut runtime.snapshot.tasks[0];
            task.status = Status::Downloading;
            task.rate_limit_retry_used = true;
            let task = task.clone();
            runtime.workers.insert(
                task.id.clone(),
                Worker {
                    cancel: watch::channel(false).0,
                    finish_recording: watch::channel(false).0,
                    trace: TraceBuilder::default(),
                    site: site_limits::site_for_task(&task),
                    recovery_deadline: None,
                    network_failure: None,
                    next_live_check_at: None,
                },
            );
            task
        };
        queue.progress(&task.id, Update::Started);
        let line = "WARNING: failed to decrypt cookies /private/secretdb";
        let warning = crate::diagnostics::DiagnosticEvent::from_component_line(line).unwrap();
        queue.progress(&task.id, Update::Diagnostic(warning));
        queue.finish(
            &task,
            Err("HTTP Error 429 for https://private.invalid/video?auth=secret-query#hidden".into()),
            false,
        );
        assert_eq!(
            queue.snapshot().tasks[0].error.as_deref(),
            Some("网站限制请求频率（HTTP 429）")
        );
        {
            let runtime = queue.state.lock().unwrap();
            let payload: String = runtime
                .db
                .query_row("SELECT payload FROM queue_snapshot", [], |row| row.get(0))
                .unwrap();
            assert!(payload.contains("browserCookies"));
            assert!(!["secretdb", "secret-query", "private.invalid", "#hidden"]
                .iter()
                .any(|secret| payload.contains(secret)));
        }
        drop(queue);

        let queue = paused_queue(temp.path());
        let report = serde_json::to_string(&queue.task_diagnostics(&task.id).unwrap()).unwrap();
        assert!(report.contains("启动下载组件"));
        assert!(report.contains("HTTP 429"));
        assert!(report.contains("读取登录状态失败"));
        queue.action(&task.id, "retry").unwrap();
        assert!(queue.task_diagnostics(&task.id).is_err());
        assert!(queue.snapshot().tasks[0].diagnostics.is_none());
    }

    #[test]
    fn guided_retries_preserve_queue_links_and_skip_diagnostics_that_changed() {
        use crate::model::{audio_preference::Fallback, VideoCodec, VideoCodecPreference};

        let temp = tempfile::tempdir().unwrap();
        let queue = paused_queue(temp.path());
        queue
            .enqueue((1..=7).map(media).collect(), options(Mode::Video))
            .unwrap();
        let schedule = now_seconds() + 3600;
        let original = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for index in [0, 4, 5] {
                let task = &mut next.tasks[index];
                task.options.advanced.format_selector = Some("9999999".into());
                task.options.advanced.audio_multistreams = true;
                apply_task_failure(
                    task,
                    TraceBuilder::default(),
                    "Requested format is not available",
                );
            }
            next.tasks[0].options.advanced.embed_metadata = true;
            next.tasks[0].options.include_cover = true;
            next.tasks[0].scheduled_at = Some(schedule);
            next.tasks[0].ignore_archive = true;
            next.tasks[0].batch_id = Some("batch".into());
            next.tasks[0]
                .subscription_origins
                .push(crate::model::SubscriptionOrigin {
                    id: "channel".into(),
                    name: "课程".into(),
                });
            next.tasks[4].item = next.tasks[0].item.clone();
            next.tasks[4].options = next.tasks[0].options.clone();
            let strict = &mut next.tasks[1];
            strict.options.audio_preference.languages = vec!["en".into()];
            strict.options.audio_preference.fallback = Fallback::Required;
            strict.options.video_codec_preference = Some(VideoCodecPreference {
                codec: VideoCodec::Hevc,
                required: true,
            });
            strict.options.video_picture_preference.min_fps = Some(60.0);
            strict.options.video_picture_preference.required = true;
            apply_task_failure(
                strict,
                TraceBuilder::default(),
                crate::model::video_picture::COMBINED_UNAVAILABLE,
            );
            next.tasks[2].options.hls_sections = vec![0, 2];
            apply_task_failure(
                &mut next.tasks[2],
                TraceBuilder::default(),
                "无法使用原生下载器精确分段",
            );
            apply_task_failure(
                &mut next.tasks[3],
                TraceBuilder::default(),
                "HTTP Error 429",
            );
            next.tasks[3].rate_limited_until = Some(schedule);
            next.tasks[6].batch_merge = Some(crate::model::BatchMerge {
                mode: crate::history_merge::MergeMode::Compatible,
                inputs: vec![next.tasks[0].id.clone(), next.tasks[1].id.clone()],
            });
            runtime.commit(next).unwrap();
            runtime.snapshot.tasks.clone()
        };
        let work = [0, 4].map(|index| staging_dir(&original[index]));
        for path in &work {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("previous.part"), b"previous attempt").unwrap();
        }
        let ids = original
            .iter()
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        let preview = json!(queue.preview_guided_retries(ids).unwrap());
        let rows = preview["rows"].as_array().unwrap();
        assert_eq!(rows[0]["changes"], json!(["automaticFormat"]));
        assert_eq!(
            rows[1]["changes"],
            json!([
                "allowAudioFallback",
                "allowCodecFallback",
                "allowPictureFallback"
            ])
        );
        assert_eq!(rows[2]["changes"], json!(["wholeHls"]));
        assert_eq!(rows[3]["kind"], "skipped");
        assert_eq!(rows[4]["kind"], "ready");
        assert_eq!(rows[6]["kind"], "skipped");
        assert!(work.iter().all(|path| path.exists()));
        let single = json!(queue.task_diagnostics(&original[0].id).unwrap());
        assert_eq!(single["retryEdit"]["changes"], rows[0]["changes"]);
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            apply_task_failure(
                &mut next.tasks[5],
                TraceBuilder::default(),
                "HTTP Error 429",
            );
            runtime.commit(next).unwrap();
        }
        let requests = [0, 1, 3, 4, 5].map(|index| {
            serde_json::from_value::<GuidedRetryRequest>(json!({ "id": rows[index]["id"],
                "changes": rows[index].get("changes").cloned().unwrap_or_else(|| json!(["automaticFormat"])) })).unwrap()
        }).into();
        let result = json!(queue.apply_guided_retries(requests).unwrap());
        assert_eq!(result["applied"], 2);
        assert_eq!(result["skipped"].as_array().unwrap().len(), 3);
        assert!(result["skipped"][1]["reason"]
            .as_str()
            .unwrap()
            .contains("相同下载"));
        let tasks = queue.snapshot().tasks;
        assert_eq!(tasks[0].status, Status::Waiting);
        assert_eq!(tasks[0].scheduled_at, Some(schedule));
        assert_eq!(tasks[0].destination, original[0].destination);
        assert!(
            tasks[0].ignore_archive
                && tasks[0].options.include_cover
                && tasks[0].options.advanced.embed_metadata
        );
        assert_eq!(tasks[0].batch_id.as_deref(), Some("batch"));
        assert!(tasks[0].belongs_to_subscription("channel"));
        assert!(tasks[0].options.advanced.format_selector().is_none());
        assert!(!tasks[0].options.advanced.audio_multistreams);
        assert_eq!(tasks[1].options.audio_preference.languages, ["en"]);
        assert_eq!(
            tasks[1].options.audio_preference.fallback,
            Fallback::Automatic
        );
        assert_eq!(
            tasks[1].options.video_picture_preference.min_fps,
            Some(60.0)
        );
        assert!(!tasks[1].options.video_picture_preference.required);
        assert!(!tasks[1].options.video_codec_preference.unwrap().required);
        assert_eq!(tasks[2].options.hls_sections, [0, 2]);
        for index in 2..=5 {
            assert_eq!(tasks[index].id, original[index].id);
            assert_eq!(tasks[index].status, Status::Failed);
        }
        assert_eq!(
            tasks[6].batch_merge.as_ref().unwrap().inputs,
            [tasks[0].id.clone(), tasks[1].id.clone()]
        );
        assert!(!work[0].exists());
        assert!(work[1].join("previous.part").is_file());
        drop(queue);
        let restored = paused_queue(temp.path()).snapshot();
        assert_eq!(restored.tasks[0].id, tasks[0].id);
        assert_eq!(
            restored.tasks[6].batch_merge.as_ref().unwrap().inputs,
            [tasks[0].id.clone(), tasks[1].id.clone()]
        );
    }

    #[test]
    fn edited_retry_keeps_uncreated_original_folder_unless_reset() {
        for (explicit, reset) in [(false, false), (true, false), (false, true)] {
            let temp = tempfile::tempdir().unwrap();
            let queue = paused_queue(temp.path());
            let current = PathBuf::from(queue.settings().destination);
            let concrete = current.join("Original group");
            let item = media(1);
            let recipe = options(Mode::Video);
            queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
            let original_id = {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                let task = &mut next.tasks[0];
                task.destination = concrete.to_string_lossy().into();
                apply_task_failure(task, TraceBuilder::default(), "test failure");
                let id = task.id.clone();
                runtime.commit(next).unwrap();
                id
            };
            let missing_custom = current.join("Other folder");
            assert!(queue
                .retry_with_options(
                    &original_id,
                    item.clone(),
                    recipe.clone(),
                    Some(&missing_custom),
                    false,
                    None
                )
                .is_err());
            assert_eq!(queue.snapshot().tasks[0].status, Status::Failed);
            assert!(!concrete.exists());
            queue
                .retry_with_options(
                    &original_id,
                    item,
                    recipe,
                    explicit.then_some(concrete.as_path()),
                    reset,
                    None,
                )
                .unwrap();
            let tasks = queue.snapshot().tasks;
            assert_eq!(tasks.len(), 1);
            assert_eq!(
                Path::new(&tasks[0].destination),
                if reset { &current } else { &concrete }
            );
        }
    }

    #[test]
    #[ignore = "requires bundled yt-dlp/FFmpeg and the local media fixture"]
    fn edited_retry_recovers_failed_loopback_task_after_reopen() {
        async fn wait(queue: &Queue, id: &str, status: Status) -> Task {
            tokio::time::timeout(Duration::from_secs(40), async {
                loop {
                    let task = queue
                        .snapshot()
                        .tasks
                        .into_iter()
                        .find(|task| task.id == id)
                        .unwrap();
                    if task.status == status {
                        break task;
                    }
                    if status == Status::Done && task.status == Status::Failed {
                        panic!("edited retry failed: {:?}", task.error);
                    }
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
            })
            .await
            .unwrap()
        }

        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let output = temp.path().join("downloads");
            fs::create_dir(&output).unwrap();
            let resources = std::env::var_os("QD_TEST_RESOURCES")
                .map_or_else(|| temp.path().to_path_buf(), PathBuf::from);
            let base = std::env::var("QD_TEST_BASE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:44581".into());
            let tools = Tools::discover(&resources, temp.path().join("cache"));
            let settings = Settings {
                destination: output.to_string_lossy().into(),
                concurrency: 1,
                connection: crate::connection::Connection {
                    direct: true,
                    ..Default::default()
                },
                transcription: Default::default(),
                folder_by: Default::default(),
            };
            let database = temp.path().join("queue.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            let mut episode = media(1);
            episode.url = format!("{base}/fixture.mp4");
            episode.source_index = Some(9);
            let mut bad_recipe = options(Mode::Video);
            bad_recipe.advanced.format_selector = Some("fixture_missing_track".into());
            queue.enqueue_again(vec![episode], bad_recipe).unwrap();
            let id = queue.snapshot().tasks[0].id.clone();
            let old = wait(&queue, &id, Status::Failed).await;
            let old_staging = staging_dir(&old);
            fs::create_dir_all(&old_staging).unwrap();
            let old_partial = old_staging.join("fixture.wav.part");
            fs::write(
                &old_partial,
                b"incompatible transfer from the previous recipe",
            )
            .unwrap();
            queue.set_paused(true).unwrap();
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            let failed = queue.snapshot().tasks[0].clone();
            assert_eq!(failed.id, id);
            assert_eq!(failed.status, Status::Failed);
            assert_eq!(failed.error, old.error);
            let mut replacement = options(Mode::Audio);
            replacement.audio_format = "wav".into();
            let mut different = failed.item.clone();
            different.playlist_index = Some(1);
            assert!(queue
                .retry_with_options(
                    &id,
                    different,
                    replacement.clone(),
                    Some(&output),
                    false,
                    None
                )
                .unwrap_err()
                .contains("原任务"));
            assert!(queue
                .retry_with_options(
                    &id,
                    failed.item.clone(),
                    replacement.clone(),
                    Some(&output),
                    false,
                    Some(1)
                )
                .is_err());
            queue
                .enqueue_to(
                    vec![failed.item.clone()],
                    replacement.clone(),
                    &output,
                    false,
                )
                .unwrap();
            let duplicate = queue.snapshot().tasks[1].id.clone();
            assert!(queue
                .retry_with_options(
                    &id,
                    failed.item.clone(),
                    replacement.clone(),
                    Some(&output),
                    false,
                    None
                )
                .unwrap_err()
                .contains("已有相同下载"));
            assert_eq!(queue.snapshot().tasks[0].status, Status::Failed);
            assert_eq!(
                fs::read(&old_partial).unwrap(),
                b"incompatible transfer from the previous recipe"
            );
            queue.action(&duplicate, "remove").unwrap();

            let (first, second) = std::thread::scope(|scope| {
                let attempt = || {
                    queue.retry_with_options(
                        &id,
                        failed.item.clone(),
                        replacement.clone(),
                        Some(&output),
                        false,
                        None,
                    )
                };
                let first = scope.spawn(attempt);
                let second = scope.spawn(attempt);
                (first.join().unwrap(), second.join().unwrap())
            });
            assert_ne!(first.is_ok(), second.is_ok());
            let replacement_id = first.or(second).unwrap();
            assert_ne!(replacement_id, id);
            assert!(!old_staging.exists());
            let snapshot = queue.snapshot();
            assert_eq!(snapshot.tasks.len(), 1);
            let retry = &snapshot.tasks[0];
            assert_eq!(retry.status, Status::Waiting);
            assert_eq!(retry.item.identity(), failed.item.identity());
            assert_eq!(retry.item.source_index, Some(9));
            assert!(retry.ignore_archive);
            assert!(retry.error.is_none());
            assert!(retry.diagnostics.is_none());
            assert!(!staging_dir(retry).exists());
            assert_eq!(retry.options.mode, Mode::Audio);

            queue.set_paused(false).unwrap();
            let done = wait(&queue, &replacement_id, Status::Done).await;
            let file = queue.output_path(&done.id).unwrap();
            assert_eq!(
                file.extension().and_then(|extension| extension.to_str()),
                Some("wav")
            );
            let wav = fs::read(file).unwrap();
            assert!(wav.len() > 1024);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
        });
    }
}
