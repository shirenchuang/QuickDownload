use super::*;
use crate::model::MAX_SAFE_JSON_INTEGER;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, FileTimes, Metadata, OpenOptions},
    io::{ErrorKind, Read, Write},
    time::SystemTime,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingMove {
    pub ids: Vec<String>,
    pub destination: String,
    token: String,
    restart_unavailable: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingMovePlan {
    destination: PathBuf,
    token: String,
    rows: Vec<Row>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum MoveMode {
    Current,
    Fresh,
    Copy,
    Restart,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    title: String,
    old_destination: String,
    status: Status,
    mode: MoveMode,
    files: usize,
    bytes: u64,
    publish_pending: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingMoveProgress {
    current: String,
    completed_tasks: usize,
    total_tasks: usize,
    copied_bytes: u64,
    total_bytes: u64,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingMoveReceipt {
    moved: usize,
    copied_files: usize,
    restarted: usize,
    retried_failed: usize,
    source_folders_kept: usize,
}

#[derive(PartialEq, Eq)]
struct StagedEntry {
    relative: PathBuf,
    file: Option<FileStamp>,
}

#[derive(PartialEq, Eq)]
struct FileStamp {
    bytes: u64,
    modified: Option<SystemTime>,
}

impl FileStamp {
    fn from(info: &Metadata) -> Self {
        Self {
            bytes: info.len(),
            modified: info.modified().ok(),
        }
    }

    fn matches(&self, info: &Metadata) -> bool {
        info.is_file() && !is_redirected(info) && *self == Self::from(info)
    }
}

struct PreparedTask {
    old: Task,
    row: Row,
    stage: Vec<StagedEntry>,
    draft: Option<tempfile::TempDir>,
}

struct MoveReservation {
    queue: Queue,
    ids: Vec<String>,
}

impl Drop for MoveReservation {
    fn drop(&mut self) {
        {
            let mut runtime = self.queue.state.lock().expect("queue lock");
            for id in &self.ids {
                runtime.moving_tasks.remove(id);
            }
        }
        self.queue.kick();
    }
}

impl Queue {
    pub(crate) fn preview_pending_move(
        &self,
        ids: Vec<String>,
        destination: &Path,
    ) -> Result<PendingMovePlan, String> {
        let tasks = select_tasks(&self.state.lock().expect("queue lock"), &ids)?;
        let target = checked_destination(destination)?;
        let (tasks, token) = prepare(tasks, destination, &target, None)?;
        Ok(PendingMovePlan {
            destination: destination.to_path_buf(),
            token,
            rows: tasks.into_iter().map(|task| task.row).collect(),
        })
    }

    pub(crate) fn move_pending_tasks(
        &self,
        request: PendingMove,
        cancel: watch::Receiver<bool>,
        progress: impl Fn(PendingMoveProgress),
    ) -> Result<PendingMoveReceipt, String> {
        check_cancelled(Some(&cancel))?;
        let (tasks, _reservation) = {
            let mut runtime = self.state.lock().expect("queue lock");
            let tasks = select_tasks(&runtime, &request.ids)?;
            runtime.moving_tasks.extend(request.ids.iter().cloned());
            (
                tasks,
                MoveReservation {
                    queue: self.clone(),
                    ids: request.ids,
                },
            )
        };
        let destination = Path::new(&request.destination);
        let target = checked_destination(destination)?;
        let (mut tasks, token) = prepare(tasks, destination, &target, Some(&cancel))?;
        if token != request.token {
            return Err("任务或暂存文件已发生变化。请重新核对保存位置。".into());
        }
        tasks.retain(|task| task.row.mode != MoveMode::Current);
        if tasks.iter().any(|task| task.row.mode == MoveMode::Restart)
            && !request.restart_unavailable
        {
            return Err("请确认从头下载无法读取暂存文件的任务。".into());
        }
        let total_tasks = tasks.len();
        if total_tasks == 0 {
            return Ok(PendingMoveReceipt::default());
        }
        let total_bytes = tasks
            .iter()
            .try_fold(0u64, |sum, task| checked_bytes(sum, task.row.bytes))?;
        let mut copied_bytes = 0;
        let mut last_update = std::time::Instant::now();
        let mut buffer = vec![0; 256 * 1024];
        for (index, task) in tasks.iter_mut().enumerate() {
            check_cancelled(Some(&cancel))?;
            let report = |completed_tasks, copied_bytes| {
                progress(PendingMoveProgress {
                    current: task.row.title.clone(),
                    completed_tasks,
                    total_tasks,
                    copied_bytes,
                    total_bytes,
                })
            };
            report(index, copied_bytes);
            if task.row.mode == MoveMode::Copy {
                let root = staging_root(destination, &target)?;
                let draft = tempfile::Builder::new()
                    .prefix("move-")
                    .rand_bytes(24)
                    .tempdir_in(root)
                    .map_err(move_error)?;
                let source = staging_dir(&task.old);
                copy_stage(
                    &source,
                    draft.path(),
                    &task.stage,
                    &cancel,
                    &mut buffer,
                    |bytes| {
                        copied_bytes += bytes;
                        if last_update.elapsed() >= Duration::from_millis(125) {
                            report(index, copied_bytes);
                            last_update = std::time::Instant::now();
                        }
                    },
                )?;
                task.draft = Some(draft);
            }
            report(index + 1, copied_bytes);
        }

        check_cancelled(Some(&cancel))?;
        if checked_destination(destination)? != target {
            return Err("新的保存位置已发生变化。请重新选择。".into());
        }
        if tasks.iter().any(|task| {
            task.draft
                .as_ref()
                .is_some_and(|draft| !draft_intact(draft.path(), &task.stage))
        }) {
            return Err("新的暂存文件已无法读取。请重新核对保存位置。".into());
        }
        // Each copy already has its own private directory. A single queue commit adopts all of them.
        let mut receipt = self.commit_pending_move(&tasks, destination, &cancel)?;
        let adopted = tasks
            .into_iter()
            .filter_map(|mut task| task.draft.take().map(|draft| (task, draft.keep())))
            .collect::<Vec<_>>();
        for (task, draft) in adopted {
            let source = staging_dir(&task.old);
            if !draft_intact(&draft, &task.stage)
                || !inspect_stage(&task.old, None).is_ok_and(|entries| entries == task.stage)
                || fs::remove_dir_all(source).is_err()
            {
                receipt.source_folders_kept += 1;
            }
        }
        Ok(receipt)
    }

    fn commit_pending_move(
        &self,
        tasks: &[PreparedTask],
        destination: &Path,
        cancel: &watch::Receiver<bool>,
    ) -> Result<PendingMoveReceipt, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        check_cancelled(Some(cancel))?;
        if runtime.stopping {
            return Err("应用正在退出，请稍后重试。".into());
        }
        let changes: HashMap<_, _> = tasks
            .iter()
            .map(|task| (task.old.id.as_str(), task))
            .collect();
        let mut next = runtime.snapshot.clone();
        let mut reserved = output_directories(&next.tasks);
        let mut abandoned_archive = Vec::new();
        let mut receipt = PendingMoveReceipt::default();
        for task in &mut next.tasks {
            let Some(change) = changes.get(task.id.as_str()) else {
                continue;
            };
            if !runtime.moving_tasks.contains(&task.id)
                || !eligible(task)
                || task.status != change.old.status
                || task.destination != change.old.destination
                || task.staging_folder != change.old.staging_folder
            {
                return Err("任务状态已发生变化。请重新核对保存位置。".into());
            }
            task.destination = destination.to_string_lossy().into_owned();
            task.require_existing_destination = true;
            task.waiting_for_destination = false;
            task.staging_folder = Some(match change.draft.as_ref() {
                Some(draft) => draft
                    .path()
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("新暂存目录名称无效。")?
                    .to_owned(),
                None => new_staging_folder_name(),
            });
            if let Some(style) = task.options.advanced.task_folder_style {
                task.folder_name = Some(reserved.name(
                    destination,
                    &task.item.title,
                    task.item.source_index.or(task.item.playlist_index),
                    style,
                )?);
            } else if !reserved.reserve(&published_dir(task))? {
                return Err(format!(
                    "「{}」的成品文件夹已被占用，请选择其他位置。",
                    task.item.title
                ));
            }
            if change.row.mode == MoveMode::Restart {
                task.publish_pending = false;
                task.progress = None;
                task.recording_seconds = None;
                task.media_files.clear();
                task.audio_files.clear();
                task.subtitle_files.clear();
                task.publication_time = None;
                task.media_issues.clear();
                task.missing_attachments.clear();
                task.missing_subtitle_tracks.clear();
                task.video_audio.clear();
                task.size_result = None;
                abandoned_archive.push((change.old.id.as_str(), false));
                receipt.restarted += 1;
            }
            if task.status == Status::Failed {
                requeue_task(task);
                receipt.retried_failed += 1;
            }
            receipt.moved += 1;
            receipt.copied_files += change.row.files;
        }
        if receipt.moved != tasks.len() {
            return Err("有任务已无法访问。请重新核对。".into());
        }
        runtime.commit_archive(next, &abandoned_archive)?;
        Ok(receipt)
    }
}

fn eligible(task: &Task) -> bool {
    matches!(task.status, Status::Waiting | Status::Paused | Status::Failed)
        && task.output_path.is_none()
}

fn select_tasks(runtime: &Runtime, ids: &[String]) -> Result<Vec<Task>, String> {
    if runtime.stopping {
        return Err("应用正在退出，请稍后重试。".into());
    }
    if ids.is_empty() {
        return Err("请选择要更换保存位置的任务。".into());
    }
    let requested: HashSet<_> = ids.iter().map(String::as_str).collect();
    let tasks: Vec<_> = runtime
        .snapshot
        .tasks
        .iter()
        .filter(|task| requested.contains(task.id.as_str()))
        .collect();
    if tasks.len() != ids.len()
        || tasks.iter().any(|task| {
            !eligible(task)
                || runtime.workers.contains_key(&task.id)
                || runtime.moving_tasks.contains(&task.id)
        })
    {
        return Err("可更换待下载、已暂停或下载失败且已停止写入的任务。请重新核对。".into());
    }
    Ok(tasks.into_iter().cloned().collect())
}

fn checked_destination(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() || !DestinationCheck::Directory(path.to_path_buf()).available() {
        return Err("请重新选择已连接的保存文件夹。".into());
    }
    let canonical = path.canonicalize().map_err(move_error)?;
    if canonical
        .components()
        .any(|part| part.as_os_str().eq_ignore_ascii_case(".quickdownload"))
    {
        return Err("请选择暂存目录之外的保存文件夹。".into());
    }
    check_staging_root(&path.join(".quickdownload"), &canonical)?;
    Ok(canonical)
}

fn check_staging_root(root: &Path, target: &Path) -> Result<(), String> {
    let info = match fs::symlink_metadata(root) {
        Ok(info) => info,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(move_error(error)),
    };
    if !info.is_dir()
        || is_redirected(&info)
        || root.canonicalize().map_err(move_error)? != target.join(".quickdownload")
    {
        return Err("新位置的暂存目录已被占用或重定向。".into());
    }
    Ok(())
}

fn staging_root(destination: &Path, target: &Path) -> Result<PathBuf, String> {
    if checked_destination(destination)? != target {
        return Err("新的保存位置已发生变化。".into());
    }
    let root = destination.join(".quickdownload");
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(error) => return Err(move_error(error)),
    }
    check_staging_root(&root, target)?;
    Ok(root)
}

fn prepare(
    tasks: Vec<Task>,
    destination: &Path,
    target: &Path,
    cancel: Option<&watch::Receiver<bool>>,
) -> Result<(Vec<PreparedTask>, String), String> {
    let mut prepared = Vec::new();
    for task in tasks {
        check_cancelled(cancel)?;
        let (mode, stage) = if same_destination(Path::new(&task.destination), destination) {
            (MoveMode::Current, Vec::new())
        } else {
            if recovered_output(&task).is_some() {
                return Err("原位置已有完成的成品。请刷新后重试。".into());
            }
            let stage = inspect_stage(&task, cancel);
            check_cancelled(cancel)?;
            match stage {
                Ok(entries)
                    if entries.iter().any(|entry| entry.file.is_some())
                        && (!task.publish_pending
                            || select_output(&task, &staging_dir(&task)).is_ok()) =>
                {
                    (MoveMode::Copy, entries)
                }
                Ok(_)
                    if !task.publish_pending
                        && !task.progress.is_some_and(|progress| progress > 0.0) =>
                {
                    (MoveMode::Fresh, Vec::new())
                }
                _ => (MoveMode::Restart, Vec::new()),
            }
        };
        let bytes = stage
            .iter()
            .filter_map(|entry| entry.file.as_ref())
            .try_fold(0u64, |sum, stamp| checked_bytes(sum, stamp.bytes))?;
        let row = Row {
            id: task.id.clone(),
            title: task.item.title.clone(),
            old_destination: task.destination.clone(),
            status: task.status,
            mode,
            files: stage.iter().filter(|entry| entry.file.is_some()).count(),
            bytes,
            publish_pending: task.publish_pending,
        };
        prepared.push(PreparedTask {
            old: task,
            row,
            stage,
            draft: None,
        });
    }
    if prepared.iter().any(|task| task.row.mode != MoveMode::Current) {
        let total_bytes = prepared
            .iter()
            .try_fold(0u64, |sum, task| checked_bytes(sum, task.row.bytes))?;
        use output_folders::storage::{inspect_destination, Storage};
        match inspect_destination(destination, true) {
            Storage::Available { free_bytes, .. } if free_bytes == 0 || free_bytes < total_bytes => {
                return Err("新位置空间不足，请选择其他保存文件夹。".into());
            }
            Storage::ReadOnly => return Err("新位置是只读磁盘，请选择可写的文件夹。".into()),
            Storage::Available { .. } | Storage::Unknown => {}
            _ => return Err("新位置无法访问，请重新选择保存文件夹。".into()),
        }
    }
    let rows = prepared.iter().map(|task| &task.row).collect::<Vec<_>>();
    let fingerprint = serde_json::to_vec(&(destination, target, rows)).map_err(move_error)?;
    Ok((prepared, hex::encode(Sha256::digest(fingerprint))))
}

fn inspect_stage(
    task: &Task,
    cancel: Option<&watch::Receiver<bool>>,
) -> Result<Vec<StagedEntry>, String> {
    if DestinationCheck::for_task(task).is_some_and(|check| !check.available()) {
        return Err(DESTINATION_UNAVAILABLE.into());
    }
    let root = staging_dir(task);
    let info = match fs::symlink_metadata(&root) {
        Ok(info) => info,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(move_error(error)),
    };
    let expected = Path::new(&task.destination)
        .canonicalize()
        .map_err(move_error)?
        .join(".quickdownload")
        .join(root.file_name().expect("task staging directory has a name"));
    if !info.is_dir()
        || is_redirected(&info)
        || root.canonicalize().map_err(move_error)? != expected
    {
        return Err("原暂存目录已发生变化。".into());
    }
    let mut found = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(directory) = pending.pop() {
        check_cancelled(cancel)?;
        for entry in fs::read_dir(directory).map_err(move_error)? {
            check_cancelled(cancel)?;
            let path = entry.map_err(move_error)?.path();
            let info = fs::symlink_metadata(&path).map_err(move_error)?;
            if is_redirected(&info) || !(info.is_dir() || info.is_file()) {
                return Err("原暂存目录含有链接或无法迁移的文件。".into());
            }
            let relative = path
                .strip_prefix(&root)
                .expect("staged path is below its root")
                .to_path_buf();
            found.push(StagedEntry {
                relative,
                file: info.is_file().then(|| FileStamp::from(&info)),
            });
            if info.is_dir() {
                pending.push(path);
            }
        }
    }
    found.sort_by(|left, right| left.relative.cmp(&right.relative));
    Ok(found)
}

fn copy_stage(
    source: &Path,
    destination: &Path,
    stage: &[StagedEntry],
    cancel: &watch::Receiver<bool>,
    buffer: &mut [u8],
    mut advance: impl FnMut(u64),
) -> Result<(), String> {
    let changed = || "暂存文件在迁移期间发生变化。请重新核对。".to_owned();
    for entry in stage {
        check_cancelled(Some(cancel))?;
        let output = destination.join(&entry.relative);
        let Some(stamp) = &entry.file else {
            fs::create_dir(output).map_err(move_error)?;
            continue;
        };
        let path = source.join(&entry.relative);
        if !fs::symlink_metadata(&path).is_ok_and(|info| stamp.matches(&info)) {
            return Err(changed());
        }
        let mut input = File::open(&path).map_err(move_error)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)
            .map_err(move_error)?;
        let mut remaining = stamp.bytes;
        while remaining > 0 {
            check_cancelled(Some(cancel))?;
            let limit = remaining.min(buffer.len() as u64) as usize;
            let count = input.read(&mut buffer[..limit]).map_err(move_error)?;
            if count == 0 {
                return Err(changed());
            }
            output.write_all(&buffer[..count]).map_err(move_error)?;
            remaining -= count as u64;
            advance(count as u64);
        }
        if !input.metadata().is_ok_and(|info| stamp.matches(&info))
            || !fs::symlink_metadata(path).is_ok_and(|info| stamp.matches(&info))
        {
            return Err(changed());
        }
        if let Some(modified) = stamp.modified {
            output
                .set_times(FileTimes::new().set_modified(modified))
                .map_err(move_error)?;
        }
        output.sync_all().map_err(move_error)?;
    }
    Ok(())
}

fn draft_intact(root: &Path, stage: &[StagedEntry]) -> bool {
    fs::symlink_metadata(root).is_ok_and(|info| info.is_dir() && !is_redirected(&info))
        && stage.iter().all(|entry| {
            fs::symlink_metadata(root.join(&entry.relative)).is_ok_and(|info| {
                !is_redirected(&info)
                    && entry.file.as_ref().map_or_else(
                        || info.is_dir(),
                        |stamp| info.is_file() && info.len() == stamp.bytes,
                    )
            })
        })
}

pub(super) fn is_redirected(info: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        info.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        info.file_type().is_symlink()
    }
}

fn check_cancelled(cancel: Option<&watch::Receiver<bool>>) -> Result<(), String> {
    if cancel.is_some_and(|receiver| *receiver.borrow()) {
        return Err("已取消更换保存位置。".into());
    }
    Ok(())
}

fn checked_bytes(left: u64, right: u64) -> Result<u64, String> {
    left.checked_add(right)
        .filter(|bytes| *bytes <= MAX_SAFE_JSON_INTEGER)
        .ok_or_else(|| "暂存体积超过本次迁移范围。".into())
}

fn move_error(error: impl std::fmt::Display) -> String {
    format!("无法更换保存位置。{error}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{queue::tests::media, smoke::options};

    fn settings(directory: &Path) -> Settings {
        Settings {
            destination: directory.join("Downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            folder_by: FolderBy::Flat,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
        }
    }

    fn request(ids: &[String], plan: &PendingMovePlan, restart_unavailable: bool) -> PendingMove {
        PendingMove {
            ids: ids.to_vec(),
            destination: plan.destination.to_string_lossy().into_owned(),
            token: plan.token.clone(),
            restart_unavailable,
        }
    }

    #[test]
    fn moving_a_failed_task_keeps_its_batch_and_schedule_and_excludes_other_retries() {
        let root = tempfile::tempdir().unwrap();
        let database = root.path().join("queue.sqlite3");
        let settings = settings(root.path());
        let tools = Tools::discover(root.path(), root.path().join("cache"));
        let target = root.path().join("another disk");
        fs::create_dir(&target).unwrap();
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let scheduled = now_seconds() + 3600;
        let recipe = options(Mode::Video);
        queue
            .enqueue_items(
                vec![media(1), media(2)],
                recipe.clone(),
                None,
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let before = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            apply_task_failure(task, TraceBuilder::default(), "No space left on device");
            task.progress = Some(25.0);
            let task = task.clone();
            runtime.commit(next).unwrap();
            task
        };
        let stage = staging_dir(&before);
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("video.mp4.part"), b"downloaded part").unwrap();
        assert_eq!(
            serde_json::to_value(queue.task_diagnostics(&before.id).unwrap()).unwrap()
                ["storageRecovery"],
            true
        );
        let ids = vec![before.id.clone()];
        let same = queue
            .preview_pending_move(ids.clone(), Path::new(&before.destination))
            .unwrap();
        let (_send, cancel) = watch::channel(false);
        assert_eq!(
            queue
                .move_pending_tasks(request(&ids, &same, false), cancel.clone(), |_| {})
                .unwrap()
                .retried_failed,
            0
        );
        assert_eq!(queue.snapshot().tasks[0].status, Status::Failed);

        let plan = queue.preview_pending_move(ids.clone(), &target).unwrap();
        assert_eq!(plan.rows[0].status, Status::Failed);
        assert_eq!(plan.rows[0].mode, MoveMode::Copy);
        let moved = queue
            .move_pending_tasks(request(&ids, &plan, false), cancel, |_| {
                assert_eq!(queue.retry_failed(None).unwrap(), 0);
                assert!(queue
                    .retry_with_options(
                        &before.id,
                        before.item.clone(),
                        recipe.clone(),
                        None,
                        false,
                        None,
                    )
                    .unwrap_err()
                    .contains("正在更换"));
            })
            .unwrap();
        assert_eq!(
            (moved.moved, moved.copied_files, moved.retried_failed),
            (1, 1, 1)
        );
        assert!(!stage.exists());
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        let after = &queue.snapshot().tasks[0];
        assert_eq!(after.id, before.id);
        assert_eq!(after.batch_id, before.batch_id);
        assert_eq!(after.scheduled_at, Some(scheduled));
        assert_eq!(after.status, Status::Waiting);
        assert_eq!(after.progress, Some(25.0));
        assert!(after.error.is_none() && after.diagnostics.is_none());
        assert_eq!(
            serde_json::to_value(&after.options).unwrap(),
            serde_json::to_value(&recipe).unwrap()
        );
        assert_eq!(Path::new(&after.destination), target);
        assert_eq!(
            fs::read(staging_dir(after).join("video.mp4.part")).unwrap(),
            b"downloaded part"
        );
    }

    #[test]
    #[ignore = "requires bundled tools and the local transfer fixture"]
    fn failed_transfer_resumes_at_the_copied_byte_after_moving() {
        async fn finished(queue: &Queue) -> Task {
            tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    let task = queue.snapshot().tasks.remove(0);
                    if matches!(task.status, Status::Failed | Status::Done) {
                        return task;
                    }
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            })
            .await
            .unwrap()
        }

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let mut settings = settings(root.path());
            settings.connection.auto_retry_downloads = false;
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let database = root.path().join("queue.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            let run = Uuid::new_v4();
            let mut recipe = options(Mode::Video);
            recipe.transfer.retries = Some(1);
            let item = MediaItem {
                url: format!("{base}/transfer-queue-interrupt.html?run={run}"),
                ..media(1)
            };
            queue.enqueue(vec![item], recipe).unwrap();
            let task = finished(&queue).await;
            assert_eq!(task.status, Status::Failed);
            let original = staging_dir(&task);
            let part = fs::read_dir(&original)
                .unwrap()
                .map(Result::unwrap)
                .find(|file| file.path().extension().is_some_and(|ext| ext == "part"))
                .unwrap();
            let offset = part.metadata().unwrap().len();
            assert!(offset > 0);

            queue.set_paused(true).unwrap();
            let target = root.path().join("new target");
            fs::create_dir(&target).unwrap();
            let ids = vec![task.id.clone()];
            let plan = queue.preview_pending_move(ids.clone(), &target).unwrap();
            assert_eq!(plan.rows[0].mode, MoveMode::Copy);
            let (_send, cancel) = watch::channel(false);
            let receipt = queue
                .move_pending_tasks(request(&ids, &plan, false), cancel, |_| {})
                .unwrap();
            assert_eq!(receipt.retried_failed, 1);
            let waiting = queue.snapshot().tasks.remove(0);
            assert_eq!(waiting.status, Status::Waiting);
            assert_eq!(waiting.id, task.id);
            assert_eq!(
                staging_dir(&waiting)
                    .join(part.file_name())
                    .metadata()
                    .unwrap()
                    .len(),
                offset
            );
            assert!(!original.exists());
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            queue.set_paused(false).unwrap();
            let done = finished(&queue).await;
            assert_eq!(done.status, Status::Done, "{:?}", done.error);
            let output = queue.output_path(&task.id).unwrap();
            assert!(output.starts_with(&target));
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let stats: Value = serde_json::from_str(
                &client
                    .get(format!("{base}/transfer-stats?run={run}"))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                stats["queue-interrupt"]["attemptTimes"]
                    .as_array()
                    .unwrap()
                    .len(),
                3
            );
            assert_eq!(
                stats["queue-interrupt"]["ranges"][2],
                format!("bytes={offset}-")
            );
            let source = client
                .get(format!("{base}/fixture.mp4?run={run}&case=site-peer"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(fs::read(output).unwrap(), source.as_ref());
        });
    }

    #[test]
    fn batch_move_retains_order_and_options_and_cancellation_leaves_original_staging() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let origin = root.join("original");
        let detached = root.join("detached");
        let target = root.join("project");
        for path in [&origin, &target] {
            fs::create_dir(path).unwrap();
        }
        let database = root.join("queue.sqlite3");
        let tools = Tools::discover(root, root.join("cache"));
        let settings = settings(root);
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let mut recipe = options(Mode::Video);
        recipe.advanced.task_folder_style = Some(crate::advanced::TaskFolderStyle::Title);
        let scheduled = now_seconds() + 3600;
        queue
            .enqueue_items(
                vec![media(1), media(2)],
                recipe.clone(),
                Some(&origin),
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let original = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].status = Status::Paused;
            next.tasks[0].progress = Some(32.0);
            next.tasks[1].destination = root.join("offline").to_string_lossy().into_owned();
            next.tasks[1].waiting_for_destination = true;
            next.tasks[1].progress = Some(63.0);
            let tasks = next.tasks.clone();
            runtime.commit(next).unwrap();
            tasks
        };
        let first_stage = staging_dir(&original[0]);
        let second_stage = staging_dir(&original[1]);
        fs::create_dir_all(first_stage.join("章节")).unwrap();
        fs::create_dir_all(&second_stage).unwrap();
        fs::write(first_stage.join("视频.mp4.part"), b"partial media").unwrap();
        fs::write(first_stage.join("章节/字幕.srt"), b"saved subtitle").unwrap();
        fs::write(second_stage.join("另一条.mp4.part"), b"detached partial").unwrap();
        fs::rename(Path::new(&original[1].destination), &detached).unwrap();
        fs::create_dir(published_dir(&Task {
            destination: target.to_string_lossy().into_owned(),
            ..original[0].clone()
        }))
        .unwrap();
        let ids = vec![original[1].id.clone(), original[0].id.clone()];
        let stale = queue.preview_pending_move(ids.clone(), &target).unwrap();
        assert_eq!(
            stale.rows.iter().map(|row| row.mode).collect::<Vec<_>>(),
            [MoveMode::Copy, MoveMode::Restart]
        );
        assert_eq!(stale.rows[0].id, original[0].id);
        let (_send, signal) = watch::channel(false);
        assert!(queue
            .move_pending_tasks(request(&ids, &stale, false), signal.clone(), |_| {})
            .unwrap_err()
            .contains("从头下载"));
        fs::write(first_stage.join("格式.ytdl"), b"fragment state").unwrap();
        assert!(queue
            .move_pending_tasks(request(&ids, &stale, true), signal.clone(), |_| {})
            .unwrap_err()
            .contains("发生变化"));
        let plan = queue.preview_pending_move(ids.clone(), &target).unwrap();
        let (cancel, signal_cancel) = watch::channel(false);
        assert!(queue
            .move_pending_tasks(request(&ids, &plan, true), signal_cancel, |progress| {
                if progress.completed_tasks == 1 {
                    assert!(queue.action(&original[0].id, "remove").is_err());
                    cancel.send_replace(true);
                }
            })
            .unwrap_err()
            .contains("取消"));
        assert!(first_stage.join("视频.mp4.part").is_file());
        assert_eq!(
            fs::read_dir(target.join(".quickdownload")).unwrap().count(),
            0
        );
        assert_eq!(
            queue.snapshot().tasks[0].destination,
            original[0].destination
        );

        let receipt = queue
            .move_pending_tasks(request(&ids, &plan, true), signal, |_| {})
            .unwrap();
        assert_eq!(
            (
                receipt.moved,
                receipt.copied_files,
                receipt.restarted,
                receipt.source_folders_kept
            ),
            (2, 3, 1, 0)
        );
        assert!(!first_stage.exists());
        assert!(detached
            .join(".quickdownload")
            .join(&original[1].id)
            .join("另一条.mp4.part")
            .is_file());
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        let moved = reopened.snapshot().tasks;
        for (before, after) in original.iter().zip(&moved) {
            assert_eq!(after.id, before.id);
            assert_eq!(after.batch_id, before.batch_id);
            assert_eq!(after.status, before.status);
            assert_eq!(after.scheduled_at, Some(scheduled));
            assert_eq!(Path::new(&after.destination), target);
            assert_eq!(json!(after.options), json!(recipe));
            assert!(!after.waiting_for_destination);
        }
        assert_eq!(
            fs::read(staging_dir(&moved[0]).join("视频.mp4.part")).unwrap(),
            b"partial media"
        );
        assert_eq!(
            fs::read(staging_dir(&moved[0]).join("章节/字幕.srt")).unwrap(),
            b"saved subtitle"
        );
        assert_eq!(moved[0].progress, Some(32.0));
        assert_ne!(moved[0].folder_name, original[0].folder_name);
        assert!(moved[1].progress.is_none());
        assert!(!staging_dir(&moved[1]).exists());
    }

    #[test]
    fn complete_staging_survives_a_save_failure_and_publishes_in_the_new_location() {
        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let target = root.join("project");
            fs::create_dir(&target).unwrap();
            let queue = Queue::open(
                &root.join("queue.sqlite3"),
                settings(root),
                Tools::discover(root, root.join("cache")),
            )
            .unwrap();
            queue.set_paused(true).unwrap();
            queue.enqueue(vec![media(1)], options(Mode::Video)).unwrap();
            let (task, file) = {
                let mut runtime = queue.state.lock().unwrap();
                let mut next = runtime.snapshot.clone();
                let task = &mut next.tasks[0];
                task.status = Status::Processing;
                let stage = staging_dir(task);
                fs::create_dir_all(&stage).unwrap();
                let path = stage.join("成品.mp4");
                fs::write(&path, b"already completed media").unwrap();
                fs::write(published_dir(task), b"unrelated item at the old output path").unwrap();
                let task = task.clone();
                runtime.commit(next).unwrap();
                (task, path)
            };
            queue.finish(
                &task,
                Ok(DownloadOutcome::Published(crate::engine::DownloadArtifacts {
                    entries: vec!["youtube finished-before-move".into()],
                    media_files: vec!["成品.mp4".into()],
                    subtitle_files: Vec::new(),
                    audio_files: Vec::new(),
                    publication_time: None,
                    media_issues: Vec::new(),
                    missing_attachments: Vec::new(),
                    missing_subtitle_tracks: Vec::new(),
                    video_audio: Default::default(),
                })),
                false,
            );
            assert_eq!(queue.snapshot().tasks[0].status, Status::Failed);
            assert!(queue.snapshot().tasks[0].publish_pending);
            let ids = vec![task.id.clone()];
            let plan = queue.preview_pending_move(ids.clone(), &target).unwrap();
            assert!(plan.rows[0].publish_pending);
            assert_eq!(plan.rows[0].mode, MoveMode::Copy);
            let (_send, signal) = watch::channel(false);
            let receipt = queue
                .move_pending_tasks(request(&ids, &plan, false), signal, |_| {})
                .unwrap();
            assert_eq!(receipt.retried_failed, 1);
            assert!(!file.exists());
            assert_eq!(
                fs::read(published_dir(&task)).unwrap(),
                b"unrelated item at the old output path"
            );
            assert_eq!(queue.archive_info().unwrap().count, 0);
            queue.set_paused(false).unwrap();
            tokio::time::timeout(Duration::from_secs(8), async {
                while queue.snapshot().tasks[0].status != Status::Done {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            let output = queue.output_path(&task.id).unwrap();
            assert!(output.starts_with(target));
            assert_eq!(fs::read(output).unwrap(), b"already completed media");
            assert_eq!(queue.archive_info().unwrap().count, 1);
        });
    }

    #[test]
    #[ignore = "requires the local HTTP transfer fixture and bundled media tools"]
    fn partially_downloaded_http_file_resumes_from_its_offset_after_move_and_restart() {
        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let destination = root.join("new-project");
            fs::create_dir(&destination).unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
            let run = Uuid::new_v4();
            let tools = Tools::discover(&resources, root.join("cache"));
            let mut settings = settings(root);
            settings.connection.speed_limit_kib = Some(100);
            let database = root.join("queue.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            let item = tools
                .analyze(
                    vec![format!("{base}/transfer-chunked.html?run={run}")],
                    &settings.connection,
                )
                .await
                .unwrap()
                .items;
            queue.enqueue(item, options(Mode::Video)).unwrap();
            let task = queue.snapshot().tasks[0].clone();
            let stage = staging_dir(&task);
            let part_file = || {
                fs::read_dir(&stage)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .find(|path| {
                        path.extension()
                            .is_some_and(|extension| extension == "part")
                    })
            };
            tokio::time::timeout(Duration::from_secs(20), async {
                while part_file()
                    .and_then(|path| path.metadata().ok())
                    .is_none_or(|info| info.len() < 65536)
                {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            queue.action(&task.id, "pause").unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while queue.has_workers() {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            let part = part_file().expect("paused request left a part file");
            let saved = fs::read(&part).unwrap();
            let stamp = part.metadata().unwrap().modified().unwrap();
            let ids = vec![task.id.clone()];
            let plan = queue
                .preview_pending_move(ids.clone(), &destination)
                .unwrap();
            assert_eq!(plan.rows[0].mode, MoveMode::Copy);
            let (_send, signal) = watch::channel(false);
            queue
                .move_pending_tasks(request(&ids, &plan, false), signal, |_| {})
                .unwrap();
            drop(queue);

            let reopened = Queue::open(&database, settings, tools).unwrap();
            let moved = reopened.snapshot().tasks[0].clone();
            assert_eq!(moved.status, Status::Paused);
            let migrated = staging_dir(&moved).join(part.file_name().unwrap());
            assert_eq!(fs::read(&migrated).unwrap(), saved);
            assert_eq!(migrated.metadata().unwrap().modified().unwrap(), stamp);
            assert!(!stage.exists());
            let mut configuration = reopened.settings();
            configuration.connection.speed_limit_kib = None;
            reopened.save_settings(configuration).unwrap();
            reopened.action(&task.id, "resume").unwrap();
            tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let current = reopened.snapshot().tasks.remove(0);
                    if current.status == Status::Done {
                        break;
                    }
                    assert_ne!(current.status, Status::Failed, "{:?}", current.error);
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let statistics = client
                .get(format!("{base}/transfer-stats?run={run}"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            let stats: Value = serde_json::from_str(&statistics).unwrap();
            let resumed_range = format!("bytes={}-", saved.len());
            assert!(
                stats["chunked"]["ranges"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|range| range
                        .as_str()
                        .is_some_and(|range| range.starts_with(&resumed_range))),
                "{stats}"
            );
            let expected = client
                .get(format!("{base}/fixture.mp4?run={run}&case=chunked"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let result = reopened.output_path(&task.id).unwrap();
            assert!(result.starts_with(destination));
            assert_eq!(fs::read(result).unwrap().as_slice(), expected.as_ref());
        });
    }
}
