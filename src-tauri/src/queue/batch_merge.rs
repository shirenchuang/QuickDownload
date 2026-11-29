use super::{new_task, prevents_duplicate, same_destination, PlannedItem, Queue};
use crate::{
    advanced::TaskFolderStyle,
    engine::{
        prepare_staging_directory, safe_component, staging_dir, DownloadArtifacts, DownloadOutcome,
        Update,
    },
    history_merge::{self, MergeMode},
    live_recording,
    model::{BatchMerge, BatchMergeRequest, DownloadOptions, MediaItem, Settings, Task},
    output_folders::Reservations,
    output_inventory,
};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BatchMergePreview {
    title: String,
    pub(super) destination: PathBuf,
    mode: MergeMode,
    reused: usize,
    #[serde(skip)]
    folder_style: Option<TaskFolderStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder_name: Option<String>,
}

impl BatchMergePreview {
    pub(super) fn preview_folder(&mut self, reserved: &mut Reservations) -> Result<(), String> {
        if let Some(style) = self.folder_style {
            self.folder_name = Some(reserved.name(&self.destination, &self.title, None, style)?);
        }
        Ok(())
    }
}

pub(super) fn plan(
    items: &[PlannedItem],
    options: &DownloadOptions,
    destination: Option<&Path>,
    settings: &Settings,
    request: BatchMergeRequest,
) -> Result<BatchMergePreview, String> {
    if !(2..=24).contains(&items.len()) || !options.wants_video() {
        return Err("请选择 2 至 24 条媒体并导出视频，用于下载后合并".into());
    }
    if items.len() * options.clip_ranges().len() > 24 {
        return Err("所选条目和片段会产生超过 24 个主视频，请减少条目或片段".into());
    }
    if options.advanced.live_from_start
        || items
            .iter()
            .any(|item| live_recording::can_record(options, &item.item))
    {
        return Err("下载后合并适用于点播，请先关闭直播与等待开播设置".into());
    }
    let title = request
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    if title.is_some_and(|title| title.chars().count() > 100 || title.chars().any(char::is_control))
    {
        return Err("合集名称须为不超过 100 个字符的单行文字".into());
    }
    Ok(BatchMergePreview {
        title: title.map_or_else(
            || {
                format!(
                    "合集 - {}",
                    items[0].item.title.chars().take(80).collect::<String>()
                )
            },
            str::to_owned,
        ),
        destination: destination
            .map_or_else(|| PathBuf::from(&settings.destination), Path::to_path_buf),
        mode: request.mode,
        reused: items
            .iter()
            .filter(|item| item.duplicate_id.is_some())
            .count(),
        folder_style: options.advanced.task_folder_style,
        folder_name: None,
    })
}

pub(super) fn matching_task<'a>(
    tasks: &'a [Task],
    plan: &BatchMergePreview,
    inputs: &[String],
    scheduled_at: Option<u64>,
) -> Option<&'a Task> {
    tasks.iter().find(|task| {
        task.batch_merge
            .as_ref()
            .is_some_and(|merge| merge.mode == plan.mode && merge.inputs == inputs)
            && task.item.title == plan.title
            && task.options.advanced.task_folder_style == plan.folder_style
            && task.scheduled_at == scheduled_at
            && same_destination(Path::new(&task.destination), &plan.destination)
            && prevents_duplicate(task, &task.item)
    })
}

pub(super) fn new_merge_task(
    mut item: MediaItem,
    plan: BatchMergePreview,
    inputs: Vec<String>,
    reserved: &mut Reservations,
) -> Result<Task, String> {
    item.title = plan.title;
    item.url.clear();
    item.source = "本地合并".into();
    item.author = None;
    item.creator = None;
    item.media_id = None;
    item.source_index = None;
    item.playlist_index = None;
    item.subtitles.clear();
    item.heights.clear();
    item.duration = None;
    item.published_on = None;
    item.view_count = None;
    item.like_count = None;
    item.comment_count = None;
    item.license = None;
    item.live_status = None;
    item.is_flat = false;
    let options = DownloadOptions {
        container: plan.mode.extension().into(),
        advanced: crate::advanced::AdvancedOptions {
            task_folder_style: plan.folder_style,
            ..Default::default()
        },
        ..DownloadOptions::default()
    };
    let mut task = new_task(item, options, plan.destination, reserved)?;
    task.batch_merge = Some(BatchMerge {
        mode: plan.mode,
        inputs,
    });
    Ok(task)
}

impl Queue {
    pub(super) async fn run_batch_merge(
        &self,
        task: &Task,
        merge: &BatchMerge,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<DownloadOutcome, String> {
        if *cancel.borrow() {
            return Err("任务已暂停".into());
        }
        let tools = self.tools.refreshed();
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
        self.progress(&task.id, Update::Processing);
        let queue = self.clone();
        let ids = merge.inputs.clone();
        let (sources, skipped_fragments) =
            tauri::async_runtime::spawn_blocking(move || source_files(&queue, &ids))
                .await
                .map_err(|_| "无法读取合并来源")??;
        let staging = staging_dir(task);
        prepare_staging_directory(task, &staging)?;
        let expected = Path::new(&task.destination)
            .canonicalize()
            .map_err(|_| "无法访问合并保存位置")?
            .join(".quickdownload")
            .join(
                staging
                    .file_name()
                    .expect("task staging directory has a name"),
            );
        if staging.canonicalize().ok().as_ref() != Some(&expected) {
            return Err("合并暂存目录位置已变更，请检查保存位置".into());
        }
        clear_interrupted_work(&staging).map_err(|_| "无法清理先前的合并暂存文件")?;
        let name = format!(
            "{}.{}",
            safe_component(&task.item.title),
            merge.mode.extension()
        );
        let output = staging.join(&name);
        // The merge writer leaves a complete output atomically. Reuse it if the app stopped
        // after merging but before the queue published the task.
        match fs::symlink_metadata(&output) {
            Ok(info) if info.is_file() && info.len() > 0 => {
                self.progress(
                    &task.id,
                    Update::SourceFragmentsSkipped(task.skipped_fragments || skipped_fragments),
                );
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                self.progress(&task.id, Update::SourceFragmentsSkipped(skipped_fragments));
                history_merge::merge(&sources, &output, merge.mode, ffmpeg, ffprobe, &mut cancel)
                    .await?;
            }
            _ => return Err("无法访问合并暂存成品".into()),
        }
        let video_audio =
            crate::saved_video_audio::inspect(&staging, vec![output], ffprobe, &mut cancel)
                .await.audio;
        if *cancel.borrow() {
            return Err("任务已暂停".into());
        }
        Ok(DownloadOutcome::Published(DownloadArtifacts {
            entries: Vec::new(),
            media_files: vec![name],
            subtitle_files: Vec::new(),
            audio_files: Vec::new(),
            publication_time: None,
            media_issues: Vec::new(),
            missing_attachments: Vec::new(),
            missing_subtitle_tracks: Vec::new(),
            video_audio,
        }))
    }
}

fn clear_interrupted_work(staging: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(history_merge::WORK_PREFIX))
        {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

fn source_files(queue: &Queue, ids: &[String]) -> Result<(Vec<PathBuf>, bool), String> {
    let mut sources = Vec::new();
    let mut seen = HashSet::new();
    let mut skipped_fragments = false;
    for (index, id) in ids.iter().enumerate() {
        let task = queue
            .finished_task(id)
            .map_err(|_| format!("第 {} 项合并来源已移除或尚未完成", index + 1))?;
        skipped_fragments |= task.skipped_fragments;
        let files = output_inventory::primary_videos(&task)
            .map_err(|_| format!("第 {} 项合并来源缺少视频成品", index + 1))?;
        for file in files {
            let path = file.canonicalize().map_err(|_| "无法读取选中的合并来源")?;
            if !seen.insert(path.clone()) {
                return Err("多个合并来源指向同一个视频文件".into());
            }
            sources.push(path);
        }
    }
    if !(2..=24).contains(&sources.len()) {
        return Err("请调整下载结果，使合并来源共包含 2 至 24 个视频文件".into());
    }
    Ok((sources, skipped_fragments))
}
