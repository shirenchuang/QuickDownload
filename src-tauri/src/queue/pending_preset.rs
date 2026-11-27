use super::*;
use sha2::{Digest, Sha256};
use std::{io::ErrorKind, time::SystemTime};
use tauri::State;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingPresetPlan {
    token: String,
    rows: Vec<Row>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    title: String,
    destination: Option<String>,
    current: Option<DownloadOptions>,
    status: Option<Status>,
    scheduled_at: Option<u64>,
    kind: Decision,
    reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Decision {
    Change,
    Restart,
    Current,
    Skipped,
}

#[derive(Serialize)]
struct Stage {
    directory: PathBuf,
    resolved: PathBuf,
    modified: Option<SystemTime>,
}

#[derive(Serialize)]
struct Edit {
    #[serde(skip)]
    index: usize,
    previous_stage: PathBuf,
    occupied: Option<Stage>,
    folder_name: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PendingPresetResult {
    changed: usize,
    restarted: usize,
    kept_staging: usize,
}

#[tauri::command]
pub(crate) async fn preview_pending_preset(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    options: DownloadOptions,
) -> Result<PendingPresetPlan, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = queue.state.lock().expect("queue lock");
        prepare(&runtime, &ids, &options).map(|(plan, _)| plan)
    })
    .await
    .map_err(|_| "核对下载方案中断。")?
}

#[tauri::command]
pub(crate) async fn apply_pending_preset(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    options: DownloadOptions,
    token: String,
    restart: bool,
) -> Result<PendingPresetResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.apply_preset(&ids, options, &token, restart))
        .await
        .map_err(|_| "更换下载方案中断。")?
}

impl Queue {
    fn apply_preset(
        &self,
        ids: &[String],
        options: DownloadOptions,
        token: &str,
        restart: bool,
    ) -> Result<PendingPresetResult, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let (plan, edits) = prepare(&runtime, ids, &options)?;
        if plan.token != token {
            return Err("任务、保存位置或暂存文件已变化，请重新核对。".into());
        }
        if edits.is_empty() {
            return Err("没有可更换下载方案的任务。".into());
        }
        let restarted = plan
            .rows
            .iter()
            .filter(|row| row.kind == Decision::Restart)
            .count();
        if restarted > 0 && !restart {
            return Err("请确认从头下载已有进度的任务。".into());
        }
        let mut next = runtime.snapshot.clone();
        let mut abandoned = Vec::with_capacity(edits.len());
        for edit in &edits {
            let task = &mut next.tasks[edit.index];
            if task.options.after_download_transcription != options.after_download_transcription {
                task.automatic_transcription = None;
                task.automatic_transcription_checkpoints.clear();
            }
            task.options.clone_from(&options);
            task.folder_name.clone_from(&edit.folder_name);
            // Never mix partial data from different download recipes.
            task.staging_folder = Some(new_staging_folder_name());
            task.progress = None;
            task.speed = None;
            task.eta = None;
            task.error = None;
            task.diagnostics = None;
            task.size_result = None;
            task.ignore_size_limits = false;
            abandoned.push(task.id.clone());
        }
        let archive: Vec<_> = abandoned.iter().map(|id| (id.as_str(), false)).collect();
        runtime.commit_archive(next, &archive)?;
        drop(runtime);
        let kept_staging = edits
            .iter()
            .filter_map(|edit| edit.occupied.as_ref())
            .filter(|stage| !stage.remove())
            .count();
        self.kick();
        Ok(PendingPresetResult {
            changed: edits.len(),
            restarted,
            kept_staging,
        })
    }
}

fn prepare(
    runtime: &Runtime,
    ids: &[String],
    options: &DownloadOptions,
) -> Result<(PendingPresetPlan, Vec<Edit>), String> {
    if runtime.stopping || ids.is_empty() {
        return Err("请选择要更换下载方案的待下载任务。".into());
    }
    options.validate()?;
    if !options.hls_sections.is_empty() || options.advanced.thumbnail_choice.is_some() {
        return Err("请使用可应用到其他链接的下载方案。".into());
    }
    runtime
        .snapshot
        .settings
        .connection
        .validate_download_speed(&options.transfer)?;

    let tasks = &runtime.snapshot.tasks;
    let existing = index_task_outputs(tasks);
    let mut requested: HashSet<_> = ids.iter().map(String::as_str).collect();
    let merge_inputs: HashSet<_> = tasks
        .iter()
        .filter(|task| task.status != Status::Done)
        .filter_map(|task| task.batch_merge.as_ref())
        .flat_map(|merge| merge.inputs.iter().map(String::as_str))
        .collect();
    let mut reserved = output_directories(tasks);
    let mut prior_edits = HashSet::new();
    let proposed = serde_json::to_value(options).map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut edits = Vec::new();
    for (index, task) in tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| requested.remove(task.id.as_str()))
    {
        let mut row = Row {
            id: task.id.clone(),
            title: task.item.title.clone(),
            destination: Some(task.destination.clone()),
            current: Some(task.options.clone()),
            status: Some(task.status),
            scheduled_at: task.scheduled_at,
            kind: Decision::Skipped,
            reason: None,
        };
        let check = (|| -> Result<Option<(Edit, Decision)>, String> {
            if runtime.moving_tasks.contains(&task.id)
                || runtime.workers.contains_key(&task.id)
                || !matches!(task.status, Status::Waiting | Status::Paused)
            {
                return Err("任务已开始或状态有变化。".into());
            }
            if serde_json::to_value(&task.options).map_err(|error| error.to_string())? == proposed {
                return Ok(None);
            }
            if task.batch_merge.is_some() || merge_inputs.contains(task.id.as_str()) {
                return Err("此任务关联着尚未完成的合并。".into());
            }
            if task.publish_pending
                || task.recording_seconds.is_some()
                || task.output_path.is_some()
                || recovered_output(task).is_some()
            {
                return Err("任务已有正在保存的成品或录制内容。".into());
            }
            crate::live_recording::validate_source(options, &task.item)?;
            if options.mode == Mode::Chat {
                crate::replay_chat::validate_source(&task.item)?;
            }
            validate_clip_bounds(&task.item, &options.clip_ranges())?;
            let path = Path::new(&task.destination);
            let recipe = effective_recipe(options, &task.item)?;
            let identity = task.item.identity();
            if existing.get(&identity).is_some_and(|candidates| {
                candidates.iter().any(|&other| {
                    other != index
                        && if prior_edits.contains(&other) {
                            same_destination(path, Path::new(&tasks[other].destination))
                                && effective_recipe(options, &tasks[other].item)
                                    .is_ok_and(|value| value == recipe)
                        } else {
                            equivalent_output(&tasks[other], &task.item, path, &recipe)
                        }
                })
            }) {
                return Err("此保存位置已有相同方案的任务或成品。".into());
            }
            let previous_stage = retry_staging_directory(task).ok_or("无法确认任务的暂存位置。")?;
            let occupied = occupied_stage(task, &previous_stage)?;
            let folder_name = edited_folder(task, options, &mut reserved)?;
            let kind = if occupied.is_some() || task.progress.is_some_and(|progress| progress > 0.0)
            {
                Decision::Restart
            } else {
                Decision::Change
            };
            Ok(Some((
                Edit {
                    index,
                    previous_stage,
                    occupied,
                    folder_name,
                },
                kind,
            )))
        })();
        match check {
            Ok(Some((edit, kind))) => {
                prior_edits.insert(index);
                row.kind = kind;
                edits.push(edit);
            }
            Ok(None) => row.kind = Decision::Current,
            Err(reason) => row.reason = Some(reason),
        }
        rows.push(row);
    }
    for id in ids.iter().filter(|id| requested.remove(id.as_str())) {
        rows.push(Row {
            id: id.clone(),
            title: "已移出的任务".into(),
            destination: None,
            current: None,
            status: None,
            scheduled_at: None,
            kind: Decision::Skipped,
            reason: Some("任务已从队列移出。".into()),
        });
    }
    let fingerprint =
        serde_json::to_vec(&(options, &rows, &edits)).map_err(|error| error.to_string())?;
    let token = hex::encode(Sha256::digest(fingerprint));
    Ok((PendingPresetPlan { token, rows }, edits))
}

fn edited_folder(
    task: &Task,
    options: &DownloadOptions,
    reserved: &mut Reservations,
) -> Result<Option<String>, String> {
    let style = options.advanced.task_folder_style;
    if style == task.options.advanced.task_folder_style {
        return Ok(task.folder_name.clone());
    }
    if let Some(style) = style {
        return reserved
            .name(
                Path::new(&task.destination),
                &task.item.title,
                task.item.source_index.or(task.item.playlist_index),
                style,
            )
            .map(Some);
    }
    let mut task = task.clone();
    task.folder_name = None;
    if !reserved.reserve(&published_dir(&task))? {
        return Err("新方案的成品文件夹已被占用。".into());
    }
    Ok(None)
}

fn occupied_stage(task: &Task, directory: &Path) -> Result<Option<Stage>, String> {
    if DestinationCheck::for_task(task).is_some_and(|check| !check.available()) {
        return Err(DESTINATION_UNAVAILABLE.into());
    }
    let unreadable = "无法安全核对原暂存位置。";
    let root = directory.parent().ok_or(unreadable)?;
    match fs::symlink_metadata(root) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(info) if info.is_dir() && !pending_move::is_redirected(&info) => {}
        _ => return Err(unreadable.into()),
    }
    let metadata = match fs::symlink_metadata(directory) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Ok(info) if info.is_dir() && !pending_move::is_redirected(&info) => info,
        _ => return Err(unreadable.into()),
    };
    let mut entries = fs::read_dir(directory).map_err(|_| unreadable)?;
    if entries
        .next()
        .transpose()
        .map_err(|_| unreadable)?
        .is_none()
    {
        return Ok(None);
    }
    Ok(Some(Stage {
        directory: directory.to_path_buf(),
        resolved: directory.canonicalize().map_err(|_| unreadable)?,
        modified: metadata.modified().ok(),
    }))
}

impl Stage {
    fn remove(&self) -> bool {
        let valid = |path: &Path, directory: bool| {
            fs::symlink_metadata(path).is_ok_and(|info| {
                info.is_dir()
                    && !pending_move::is_redirected(&info)
                    && (!directory || info.modified().ok() == self.modified)
            })
        };
        self.directory
            .parent()
            .is_some_and(|parent| valid(parent, false))
            && valid(&self.directory, true)
            && self
                .directory
                .canonicalize()
                .is_ok_and(|path| path == self.resolved)
            && fs::remove_dir_all(&self.directory).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        advanced::TaskFolderStyle,
        history_merge::MergeMode,
        queue::tests::{media, paused_queue},
    };

    fn preview(queue: &Queue, ids: &[String], options: &DownloadOptions) -> PendingPresetPlan {
        prepare(&queue.state.lock().unwrap(), ids, options)
            .unwrap()
            .0
    }

    #[test]
    fn changes_waiting_tasks_in_place_and_restarts_paused_partials_with_consent() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let scheduled = now_seconds() + 3600;
        let destination = root.path().join("Project");
        fs::create_dir(&destination).unwrap();
        queue
            .enqueue_items(
                vec![media(1), media(2)],
                DownloadOptions::default(),
                Some(&destination),
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let original = queue.snapshot().tasks;
        let ids: Vec<_> = original.iter().map(|task| task.id.clone()).collect();
        queue
            .apply_selection(&ids[1..], SelectionAction::Pause)
            .unwrap();
        let stage = staging_dir(&original[1]);
        fs::create_dir_all(&stage).unwrap();
        let partial = stage.join("download.mp4.part");
        fs::write(&partial, b"incomplete video").unwrap();
        let mut audio = DownloadOptions {
            mode: Mode::Audio,
            ..Default::default()
        };
        audio.advanced.task_folder_style = Some(TaskFolderStyle::Title);
        let plan = preview(&queue, &ids, &audio);
        assert_eq!(
            plan.rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
            [Decision::Change, Decision::Restart]
        );
        assert!(queue
            .apply_preset(&ids, audio.clone(), &plan.token, false)
            .unwrap_err()
            .contains("从头下载"));
        assert_eq!(fs::read(&partial).unwrap(), b"incomplete video");
        assert_eq!(queue.snapshot().tasks[0].options.mode, Mode::Video);

        queue.reschedule(&ids[0], scheduled + 60).unwrap();
        assert!(queue
            .apply_preset(&ids, audio.clone(), &plan.token, true)
            .unwrap_err()
            .contains("已变化"));
        assert!(partial.is_file());
        queue.reschedule(&ids[0], scheduled).unwrap();
        let plan = preview(&queue, &ids, &audio);
        let receipt = queue.apply_preset(&ids, audio, &plan.token, true).unwrap();
        assert_eq!(
            (receipt.changed, receipt.restarted, receipt.kept_staging),
            (2, 1, 0)
        );
        assert!(!stage.exists());
        drop(queue);

        let queue = paused_queue(root.path());
        let tasks = queue.snapshot().tasks;
        assert_eq!(tasks[0].status, Status::Waiting);
        assert_eq!(tasks[1].status, Status::Paused);
        for (old, new) in original.iter().zip(tasks) {
            assert_eq!(new.id, old.id);
            assert_eq!(new.destination, old.destination);
            assert_eq!(
                new.require_existing_destination,
                old.require_existing_destination
            );
            assert_eq!(new.batch_id, old.batch_id);
            assert_eq!(new.scheduled_at, Some(scheduled));
            assert_eq!(new.options.mode, Mode::Audio);
            assert_eq!(new.folder_name.as_deref(), Some(old.item.title.as_str()));
            assert_ne!(staging_dir(old), staging_dir(&new));
        }
    }

    #[test]
    fn protects_pending_merges_and_skips_equivalent_outputs() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let video = DownloadOptions::default();
        let audio = DownloadOptions {
            mode: Mode::Audio,
            ..Default::default()
        };
        queue
            .enqueue_merge(
                vec![media(1), media(2)],
                video.clone(),
                None,
                None,
                BatchMergeRequest {
                    mode: MergeMode::Compatible,
                    title: None,
                },
            )
            .unwrap();
        queue.enqueue(vec![media(3)], video.clone()).unwrap();
        queue.enqueue(vec![media(3)], audio.clone()).unwrap();
        queue.enqueue(vec![media(4)], video.clone()).unwrap();
        queue.enqueue_again(vec![media(4)], video).unwrap();
        let tasks = queue.snapshot().tasks;
        let ids: Vec<_> = tasks.iter().map(|task| task.id.clone()).collect();
        let plan = preview(&queue, &ids, &audio);
        for row in &plan.rows[..3] {
            assert_eq!(row.kind, Decision::Skipped);
            assert!(row.reason.as_deref().unwrap().contains("合并"));
        }
        assert_eq!(plan.rows[3].kind, Decision::Skipped);
        assert!(plan.rows[3].reason.as_deref().unwrap().contains("相同方案"));
        assert_eq!(plan.rows[4].kind, Decision::Current);
        assert_eq!(plan.rows[5].kind, Decision::Change);
        assert_eq!(plan.rows[6].kind, Decision::Skipped);
        let receipt = queue.apply_preset(&ids, audio, &plan.token, false).unwrap();
        assert_eq!((receipt.changed, receipt.restarted), (1, 0));
        assert_eq!(queue.snapshot().tasks[6].options.mode, Mode::Video);
    }

    #[cfg(unix)]
    #[test]
    fn leaves_redirected_staging_untouched() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        queue
            .enqueue(vec![media(1)], DownloadOptions::default())
            .unwrap();
        let task = queue.snapshot().tasks.remove(0);
        let stage = staging_dir(&task);
        let other = root.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("important.txt"), b"user data").unwrap();
        fs::create_dir_all(stage.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&other, &stage).unwrap();
        let ids = [task.id];
        let option = DownloadOptions {
            quality: Some(720),
            ..Default::default()
        };
        let plan = preview(&queue, &ids, &option);
        assert_eq!(plan.rows[0].kind, Decision::Skipped);
        assert!(queue.apply_preset(&ids, option, &plan.token, true).is_err());
        assert_eq!(fs::read(other.join("important.txt")).unwrap(), b"user data");
    }
}
