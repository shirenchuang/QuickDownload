use crate::{
    audio_export, batch_media, batch_media_tags, batch_track_export, batch_transcription,
    batch_video_conversion, editing_video,
    engine::safe_component,
    history_clips, history_delivery, history_frames, history_merge, history_playlist,
    output_inventory,
    queue::{
        manual_transcription::{
            Job as ManualTranscriptionJob, Summary as ManualTranscriptionSummary,
            Work as ManualTranscriptionWork,
        },
        PendingMove, PendingMovePlan, PendingMoveProgress, PendingMoveReceipt, Queue,
    },
    subtitle_attach, subtitle_export, task_notifications, track_export, transcription,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tauri::{
    ipc::{Channel, Response},
    AppHandle, State, WebviewWindow,
};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

#[derive(Clone, Default)]
pub struct HistoryJobs(Arc<Mutex<JobState>>);

#[derive(Default)]
struct JobState {
    active: Option<(Uuid, watch::Sender<bool>)>,
    transcription: Option<(Uuid, watch::Sender<bool>)>,
    completed: VecDeque<(Uuid, Vec<PathBuf>)>,
    subtitle_files: VecDeque<(Uuid, PathBuf)>,
    local_transcription_files: HashMap<Uuid, PathBuf>,
    local_track_files: HashMap<Uuid, PathBuf>,
    local_tag_files: HashMap<Uuid, PathBuf>,
    shutting_down: bool,
}

pub(crate) struct Reservation {
    jobs: HistoryJobs,
    id: Uuid,
    transcription: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.jobs.0.lock().expect("history operation lock");
        let slot = if self.transcription {
            &mut state.transcription
        } else {
            &mut state.active
        };
        if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
            *slot = None;
        }
    }
}

impl HistoryJobs {
    fn begin(&self, id: Uuid) -> Result<(Reservation, watch::Receiver<bool>), String> {
        self.reserve(id, false)
    }

    pub(crate) fn reserve(
        &self,
        id: Uuid,
        transcription: bool,
    ) -> Result<(Reservation, watch::Receiver<bool>), String> {
        let mut state = self.0.lock().expect("history operation lock");
        if state.shutting_down {
            return Err("应用正在退出，请稍后再处理成品。".into());
        }
        if state
            .completed
            .iter()
            .any(|(completed, _)| *completed == id)
        {
            return Err("这个任务已经完成，请重新发起。".into());
        }
        if state
            .active
            .iter()
            .chain(&state.transcription)
            .any(|(active, _)| *active == id)
        {
            return Err("这个任务正在处理。".into());
        }
        let slot = if transcription {
            &mut state.transcription
        } else {
            &mut state.active
        };
        if slot.is_some() {
            return Err(if transcription {
                "已有转写正在进行。"
            } else {
                "已有成品处理正在进行。"
            }
            .into());
        }
        let (send, receive) = watch::channel(false);
        *slot = Some((id, send));
        Ok((
            Reservation {
                jobs: self.clone(),
                id,
                transcription,
            },
            receive,
        ))
    }

    fn complete(&self, id: Uuid, path: PathBuf) {
        self.complete_outputs(id, vec![path]);
    }

    fn complete_outputs(&self, id: Uuid, paths: Vec<PathBuf>) {
        let mut state = self.0.lock().expect("history operation lock");
        if state.completed.len() == 32 {
            state.completed.pop_front();
        }
        state.completed.push_back((id, paths));
    }

    fn completed_path(&self, id: Uuid) -> Option<PathBuf> {
        self.completed_path_at(id, 0)
    }

    fn completed_path_at(&self, id: Uuid, index: usize) -> Option<PathBuf> {
        self.0
            .lock()
            .expect("history operation lock")
            .completed
            .iter()
            .find(|(completed, _)| *completed == id)
            .and_then(|(_, paths)| paths.get(index).cloned())
    }

    fn remember_subtitle_files(&self, files: Vec<(PathBuf, String)>) -> Vec<SubtitleFile> {
        let mut state = self.0.lock().expect("history operation lock");
        files
            .into_iter()
            .map(|(path, name)| {
                let id = match state
                    .subtitle_files
                    .iter()
                    .position(|(_, selected)| *selected == path)
                {
                    Some(index) => {
                        state
                            .subtitle_files
                            .remove(index)
                            .expect("selected subtitle index")
                            .0
                    }
                    None => Uuid::new_v4(),
                };
                if state.subtitle_files.len() == 128 {
                    state.subtitle_files.pop_front();
                }
                state.subtitle_files.push_back((id, path));
                SubtitleFile { id, name }
            })
            .collect()
    }

    fn subtitle_tracks(
        &self,
        edits: Vec<SubtitleTrackEdit>,
    ) -> Result<Vec<subtitle_attach::Track>, String> {
        let state = self.0.lock().expect("history operation lock");
        edits
            .into_iter()
            .map(|edit| {
                let path = state
                    .subtitle_files
                    .iter()
                    .find(|(id, _)| *id == edit.id)
                    .map(|(_, path)| path.clone())
                    .ok_or("请重新选择字幕文件。")?;
                Ok(subtitle_attach::Track {
                    path,
                    language: edit.language.trim().to_lowercase(),
                    title: edit.title.trim().into(),
                    offset_millis: edit.offset_millis,
                })
            })
            .collect()
    }

    pub fn begin_shutdown(&self) -> bool {
        let mut state = self.0.lock().expect("history operation lock");
        if state.shutting_down {
            return false;
        }
        state.shutting_down = true;
        for (_, cancel) in state.active.iter().chain(&state.transcription) {
            cancel.send_replace(true);
        }
        state.active.is_some() || state.transcription.is_some()
    }

    pub fn running(&self) -> bool {
        let state = self.0.lock().expect("history operation lock");
        state.active.is_some() || state.transcription.is_some()
    }

    pub(crate) fn shutting_down(&self) -> bool {
        self.0.lock().expect("history operation lock").shutting_down
    }

    pub(crate) fn cancel(&self, job_id: Uuid) {
        let state = self.0.lock().expect("history operation lock");
        if let Some((_, cancel)) = state
            .active
            .iter()
            .chain(&state.transcription)
            .find(|(id, _)| *id == job_id)
        {
            cancel.send_replace(true);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeInput {
    task_id: String,
    name: String,
}

#[derive(Serialize)]
pub struct VideoReceipt {
    name: String,
    path: String,
    #[serde(
        rename = "skippedFragments",
        skip_serializing_if = "std::ops::Not::not"
    )]
    skipped_fragments: bool,
}

impl VideoReceipt {
    fn from_path(path: &std::path::Path) -> Self {
        Self {
            name: path
                .file_name()
                .expect("validated output name")
                .to_string_lossy()
                .into_owned(),
            path: path.to_string_lossy().into_owned(),
            skipped_fragments: false,
        }
    }
}

fn inputs(queue: &Queue, files: Vec<MergeInput>) -> Result<(Vec<PathBuf>, bool), String> {
    let mut paths = Vec::with_capacity(files.len());
    let mut resolved = HashSet::new();
    let mut skipped_fragments = false;
    for input in files {
        let task = queue.finished_task(&input.task_id)?;
        let file = output_inventory::video_file(&task, &input.name)?;
        let path = file
            .canonicalize()
            .map_err(|_| "无法读取选中的视频文件。")?;
        if !resolved.insert(path.clone()) {
            return Err("请为合并任务选择不同的视频文件。".into());
        }
        paths.push(path);
        skipped_fragments |= task.skipped_fragments;
    }
    Ok((paths, skipped_fragments))
}

fn validate_destination(mut path: PathBuf, extension: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() || path.file_name().is_none() {
        return Err("请选择本机的保存位置。".into());
    }
    match path.extension() {
        None => {
            path.set_extension(extension);
        }
        Some(found) if found.eq_ignore_ascii_case(extension) => {}
        Some(_) => return Err(format!("请使用 .{extension} 扩展名保存成品。")),
    }
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(path),
        Ok(_) => Err("该文件名已被占用，请选择新的文件名。".into()),
        Err(error) => Err(format!("无法检查保存位置。{error}")),
    }
}

pub(crate) async fn select_new_output(
    app: &AppHandle,
    window: &WebviewWindow,
    directory: Option<&Path>,
    title: &str,
    file_name: String,
    extension: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<PathBuf>, String> {
    let (send, receive) = oneshot::channel();
    let dialog = app
        .dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .set_file_name(file_name)
        .add_filter(extension.to_ascii_uppercase(), &[extension]);
    let dialog = if let Some(directory) = directory {
        dialog.set_directory(directory)
    } else {
        dialog
    };
    dialog.save_file(move |path| {
        let _ = send.send(path);
    });
    let chosen = tokio::select! {
        biased;
        _ = cancel.changed() => return Ok(None),
        choice = receive => choice.map_err(|_| "无法打开保存对话框。")?,
    };
    chosen
        .map(|path| {
            let path = path.into_path().map_err(|_| "请选择本机的保存位置。")?;
            validate_destination(path, extension)
        })
        .transpose()
}

#[tauri::command]
pub async fn merge_history(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    files: Vec<MergeInput>,
    mode: history_merge::MergeMode,
    job_id: Uuid,
) -> Result<Option<VideoReceipt>, String> {
    if !(2..=24).contains(&files.len()) {
        return Err("请选择 2 至 24 个视频文件。".into());
    }
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let queue = queue.inner().clone();
    let (paths, skipped_fragments) =
        tauri::async_runtime::spawn_blocking(move || inputs(&queue, files))
            .await
            .map_err(|error| format!("无法核对合并来源。{error}"))??;
    if *cancel.borrow() {
        return Ok(None);
    }
    let extension = mode.extension();
    let Some(path) = select_new_output(
        &app,
        &window,
        None,
        "保存合并视频",
        format!("QuickDownload 合并.{extension}"),
        extension,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    if let Err(error) =
        history_merge::merge(&paths, &path, mode, ffmpeg, ffprobe, &mut cancel).await
    {
        return if *cancel.borrow() {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let receipt = VideoReceipt {
        skipped_fragments,
        ..VideoReceipt::from_path(&path)
    };
    jobs.complete(job_id, path);
    Ok(Some(receipt))
}

#[tauri::command]
pub fn cancel_history_operation(jobs: State<'_, HistoryJobs>, job_id: Uuid) {
    jobs.cancel(job_id);
}

#[tauri::command]
pub fn reveal_history_video(
    app: AppHandle,
    jobs: State<'_, HistoryJobs>,
    job_id: Uuid,
    index: Option<usize>,
) -> Result<(), String> {
    let path = completed_file(&jobs, job_id, index.unwrap_or_default())?;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|error| format!("无法定位成品。{error}"))
}

fn completed_file(jobs: &HistoryJobs, job_id: Uuid, index: usize) -> Result<PathBuf, String> {
    jobs.completed_path_at(job_id, index)
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|info| info.is_file()))
        .ok_or_else(|| "找不到成品，文件可能已移动。".into())
}

#[tauri::command]
pub fn open_history_video(
    app: AppHandle,
    jobs: State<'_, HistoryJobs>,
    job_id: Uuid,
    index: Option<usize>,
) -> Result<(), String> {
    let path = completed_file(&jobs, job_id, index.unwrap_or_default())?;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|error| format!("无法播放成品。{error}"))
}

#[tauri::command]
pub fn open_history_frame(
    app: AppHandle,
    jobs: State<'_, HistoryJobs>,
    job_id: Uuid,
    index: usize,
) -> Result<(), String> {
    let path = completed_file(&jobs, job_id, index)?;
    if !matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("png" | "jpg" | "webp")
    ) {
        return Err("请选择已导出的画面文件。".into());
    }
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|error| format!("无法打开图片。{error}"))
}

async fn frame_source(queue: &Queue, id: &str, name: String) -> Result<PathBuf, String> {
    let task = queue.finished_task(id)?;
    tauri::async_runtime::spawn_blocking(move || output_inventory::video_file(&task, &name))
        .await
        .map_err(|_| "无法核对画面来源。")?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FramePreviewRequest {
    id: String,
    name: String,
    track: usize,
    time: f64,
    job_id: Uuid,
}

#[tauri::command]
pub async fn preview_history_frame(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: FramePreviewRequest,
) -> Result<Response, String> {
    let (_reservation, cancel) = jobs.begin(request.job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let source = frame_source(&queue, &request.id, request.name).await?;
    let result = history_frames::preview(
        &source,
        request.track,
        request.time,
        ffmpeg,
        ffprobe,
        cancel.clone(),
    )
    .await;
    match result {
        Ok(bytes) => Ok(Response::new(bytes)),
        Err(_) if *cancel.borrow() => Ok(Response::new(Vec::<u8>::new())),
        Err(error) => Err(error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameExportRequest {
    id: String,
    name: String,
    times: Vec<f64>,
    options: history_frames::Options,
    job_id: Uuid,
}

#[tauri::command]
pub async fn export_history_frames(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: FrameExportRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<history_frames::Receipt>, String> {
    let times = history_frames::validate_times(&request.times)?;
    request.options.validate()?;
    let (_reservation, mut cancel) = jobs.begin(request.job_id)?;
    let tools = queue.tools.refreshed();
    let media_tools = tools.ffmpeg_tools()?;
    let source = frame_source(&queue, &request.id, request.name).await?;
    if *cancel.borrow() {
        return Ok(None);
    }
    let directory = source
        .parent()
        .ok_or("成品位置无效。")?
        .to_string_lossy()
        .into_owned();
    let Some(destination) =
        select_batch_folder(&app, &window, "选择画面保存目录", directory, &mut cancel).await?
    else {
        return Ok(None);
    };
    let mut receipt = match history_frames::export(
        &source,
        &destination,
        times,
        request.options,
        media_tools,
        cancel.clone(),
        |progress| {
            let _ = on_progress.send(progress);
        },
    )
    .await
    {
        Ok(receipt) => receipt,
        Err(_) if *cancel.borrow() => return Ok(None),
        Err(error) => return Err(error),
    };
    if !receipt.paths.is_empty() {
        jobs.complete_outputs(request.job_id, std::mem::take(&mut receipt.paths));
    }
    Ok(Some(receipt))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipExportRequest {
    id: String,
    name: String,
    ranges: Vec<crate::clips::ClipRange>,
    format: Option<editing_video::ExportFormat>,
    audio: Option<history_clips::AudioOptions>,
    #[serde(default)]
    subtitles: bool,
    job_id: Uuid,
    transcription_version: Option<String>,
    #[serde(default)]
    include_transcription: bool,
    embedded_subtitle: Option<history_clips::EmbeddedSubtitle>,
}

#[tauri::command]
pub async fn export_history_clips(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: ClipExportRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<history_clips::Receipt>, String> {
    let ClipExportRequest {
        id,
        name,
        ranges,
        format,
        audio,
        subtitles,
        job_id,
        transcription_version,
        include_transcription,
        embedded_subtitle,
    } = request;
    let content = match (format, audio.as_ref()) {
        (Some(format), None) => history_clips::Content::Video(format),
        (None, Some(audio)) => history_clips::Content::Audio(audio),
        _ => return Err("请选择要导出的视频或音频片段格式。".into()),
    };
    if include_transcription && transcription_version.is_none() {
        return Err("请选择要保存的转写字幕版本。".into());
    }
    if embedded_subtitle.is_some() && (subtitles || transcription_version.is_some()) {
        return Err("请确认要随片段保存的字幕来源。".into());
    }
    let align_subtitle = include_transcription || embedded_subtitle.is_some_and(|subtitle| subtitle.include);
    history_clips::validate(&ranges, content, subtitles, align_subtitle)?;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let task = queue.finished_task(&id)?;
    let audio_only = audio.is_some();
    let transcription_binding = transcription_version.map(|version| (name.clone(), version));
    let binding = transcription_binding.clone();
    let source = tauri::async_runtime::spawn_blocking(move || {
        if let Some((source, version)) = &binding {
            output_inventory::transcription_clip_source(&task, version, source)?;
        }
        if audio_only {
            let (path, kind) = output_inventory::review_file(&task, &name)?;
            return if kind == output_inventory::ReviewKind::Media {
                Ok(path)
            } else {
                Err("请选择音频或视频成品。".into())
            };
        }
        output_inventory::video_file(&task, &name)
    })
    .await
    .map_err(|_| "无法核对片段来源。")??;
    if *cancel.borrow() {
        return Ok(None);
    }
    if let Some(subtitle) = embedded_subtitle {
        subtitle.track.verify(&source)?;
    }
    let directory = source
        .parent()
        .ok_or("成品位置无效。")?
        .to_string_lossy()
        .into_owned();
    let Some(destination) =
        select_batch_folder(&app, &window, "选择片段保存目录", directory, &mut cancel).await?
    else {
        return Ok(None);
    };
    let (source, transcription) = if let Some((name, version)) = transcription_binding {
        let task = queue.finished_task(&id)?;
        tauri::async_runtime::spawn_blocking(move || {
            let source = output_inventory::transcription_clip_source(&task, &version, &name)?;
            let transcription = if include_transcription {
                let (path, kind) = output_inventory::review_file(&task, &version)?;
                if kind != output_inventory::ReviewKind::Subtitle {
                    return Err("请选择要保存的转写字幕文件。".into());
                }
                Some(path)
            } else {
                None
            };
            Ok::<_, String>((source, transcription))
        })
        .await
        .map_err(|_| "无法核对字幕对应的原文件。")??
    } else {
        (source, None)
    };
    let options = history_clips::ExportOptions {
        destination: &destination,
        content,
        subtitles,
        transcription: transcription.as_deref(),
        embedded_subtitle,
        ffmpeg,
        ffprobe,
    };
    let mut receipt =
        match history_clips::export(&source, ranges, options, cancel.clone(), |progress| {
            let _ = on_progress.send(progress);
        })
        .await
        {
            Ok(receipt) => receipt,
            Err(_) if *cancel.borrow() => return Ok(None),
            Err(error) => return Err(error),
        };
    if !receipt.paths.is_empty() {
        jobs.complete_outputs(job_id, std::mem::take(&mut receipt.paths));
    }
    Ok(Some(receipt))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoConversionRequest {
    id: String,
    name: String,
    format: editing_video::ExportFormat,
    job_id: Uuid,
    #[serde(default)]
    for_playback: bool,
}

#[tauri::command]
pub async fn convert_history_video(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: VideoConversionRequest,
) -> Result<Option<VideoReceipt>, String> {
    let VideoConversionRequest {
        id,
        name,
        format,
        job_id,
        for_playback,
    } = request;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let task = queue.finished_task(&id)?;
    let soft_playback = for_playback
        && matches!(format, editing_video::ExportFormat::Mp4)
        && output_inventory::is_transcribed_mkv(&task, &name);
    let selected = name.clone();
    let source = tauri::async_runtime::spawn_blocking(move || {
        output_inventory::video_file(&task, &selected)
    })
    .await
    .map_err(|_| "无法核对视频成品。")??;
    if *cancel.borrow() {
        return Ok(None);
    }
    if soft_playback {
        let result = batch_transcription::compatible_playback_copy(
            &queue,
            &id,
            &name,
            &source,
            ffmpeg,
            ffprobe,
            &mut cancel,
        )
        .await;
        return match result {
            Ok(path) => {
                let receipt = VideoReceipt::from_path(&path);
                jobs.complete(job_id, path);
                Ok(Some(receipt))
            }
            Err(_) if *cancel.borrow() => Ok(None),
            Err(error) => Err(error),
        };
    }
    let title = source
        .file_stem()
        .and_then(|name| name.to_str())
        .map(safe_component)
        .unwrap_or_else(|| "成品".into());
    let extension = format.extension();
    let (prompt, label) = if for_playback && matches!(format, editing_video::ExportFormat::Mp4) {
        ("另存兼容播放副本", "兼容播放")
    } else {
        ("保存转换后的视频", format.label())
    };
    let Some(path) = select_new_output(
        &app,
        &window,
        source.parent(),
        prompt,
        format!("{title} - {label}.{extension}"),
        extension,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    if let Err(error) =
        editing_video::export(&source, &path, format, ffmpeg, ffprobe, &mut cancel).await
    {
        return if *cancel.borrow() {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let receipt = VideoReceipt::from_path(&path);
    jobs.complete(job_id, path);
    Ok(Some(receipt))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryTagRequest {
    id: String,
    name: String,
    tags: crate::media_tags::MediaTags,
    job_id: Uuid,
}

#[tauri::command]
pub async fn export_history_tags(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: HistoryTagRequest,
) -> Result<Option<VideoReceipt>, String> {
    let HistoryTagRequest {
        id,
        name,
        tags,
        job_id,
    } = request;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let task = queue.finished_task(&id)?;
    let (source, kind) =
        tauri::async_runtime::spawn_blocking(move || output_inventory::review_file(&task, &name))
            .await
            .map_err(|_| "无法核对音视频成品。")??;
    if kind != output_inventory::ReviewKind::Media {
        return Err("请选择历史记录中的音视频成品。".into());
    }
    let container = history_merge::tag_copy::Container::for_path(&source)
        .ok_or("这个音视频容器不支持另存标签副本。")?;
    container.validate(&tags)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    if *cancel.borrow() {
        return Ok(None);
    }
    let title = source
        .file_stem()
        .and_then(|name| name.to_str())
        .map(safe_component)
        .unwrap_or_else(|| "成品".into());
    let extension = &container.extension;
    let Some(path) = select_new_output(
        &app,
        &window,
        source.parent(),
        "保存标签副本",
        format!("{title} - 标签副本.{extension}"),
        extension,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    if let Err(error) = history_merge::tag_copy::export(
        &source,
        &path,
        container,
        tags,
        ffmpeg,
        ffprobe,
        &mut cancel,
    )
    .await
    {
        return if *cancel.borrow() {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let receipt = VideoReceipt::from_path(&path);
    jobs.complete(job_id, path);
    Ok(Some(receipt))
}

#[derive(Serialize)]
pub struct SubtitleFile {
    id: Uuid,
    name: String,
}

#[tauri::command]
pub async fn pick_history_subtitle_files(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    id: String,
    name: String,
) -> Result<Vec<SubtitleFile>, String> {
    let task = queue.finished_task(&id)?;
    let source =
        tauri::async_runtime::spawn_blocking(move || output_inventory::video_file(&task, &name))
            .await
            .map_err(|_| "无法核对视频成品。")??;
    let parent = source.parent().ok_or("成品位置无效。")?;
    let (send, receive) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_directory(parent)
        .set_title("选择字幕文件")
        .add_filter("字幕文件", subtitle_attach::EXTENSIONS)
        .pick_files(move |paths| {
            let _ = send.send(paths);
        });
    let Some(paths) = receive.await.map_err(|_| "无法打开字幕文件选择器。")? else {
        return Ok(Vec::new());
    };
    if paths.len() > subtitle_attach::MAX_FILES {
        return Err(format!(
            "每次最多选择 {} 份字幕文件。",
            subtitle_attach::MAX_FILES
        ));
    }
    let files = tauri::async_runtime::spawn_blocking(move || {
        paths
            .into_iter()
            .map(|path| {
                let path = path.into_path().map_err(|_| "请选择本机的字幕文件。")?;
                let name = subtitle_attach::file_name(&path)?;
                let path = path
                    .canonicalize()
                    .map_err(|_| format!("无法读取字幕「{name}」。"))?;
                Ok((path, name))
            })
            .collect::<Result<Vec<_>, String>>()
    })
    .await
    .map_err(|_| "无法核对选中的字幕文件。")??;
    Ok(jobs.remember_subtitle_files(files))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubtitleTrackEdit {
    id: Uuid,
    language: String,
    title: String,
    #[serde(default)]
    offset_millis: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleAttachRequest {
    id: String,
    name: String,
    files: Vec<SubtitleTrackEdit>,
    container: subtitle_attach::Container,
    keep_subtitles: bool,
    default_track: Option<usize>,
    job_id: Uuid,
}

#[tauri::command]
pub async fn attach_history_subtitles(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: SubtitleAttachRequest,
) -> Result<Option<VideoReceipt>, String> {
    let SubtitleAttachRequest {
        id,
        name,
        files,
        container,
        keep_subtitles,
        default_track,
        job_id,
    } = request;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    if !(1..=subtitle_attach::MAX_FILES).contains(&files.len()) {
        return Err(format!(
            "请选择 1 至 {} 份字幕文件。",
            subtitle_attach::MAX_FILES
        ));
    }
    let files = jobs.subtitle_tracks(files)?;
    let task = queue.finished_task(&id)?;
    let source =
        tauri::async_runtime::spawn_blocking(move || output_inventory::video_file(&task, &name))
            .await
            .map_err(|_| "无法核对视频成品。")??;
    if *cancel.borrow() {
        return Ok(None);
    }
    let parent = source.parent().ok_or("成品位置无效。")?;
    let title = source
        .file_stem()
        .and_then(|name| name.to_str())
        .map(safe_component)
        .unwrap_or_else(|| "成品".into());
    let extension = container.extension();
    let Some(path) = select_new_output(
        &app,
        &window,
        Some(parent),
        "另存带字幕的视频",
        format!("{title} - 带字幕.{extension}"),
        extension,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let options = subtitle_attach::Options {
        container,
        keep_subtitles,
        default_track,
        preferred_audio: None,
    };
    if let Err(error) =
        subtitle_attach::attach(&source, &path, files, options, ffmpeg, ffprobe, &mut cancel).await
    {
        return if *cancel.borrow() {
            Ok(None)
        } else {
            Err(error)
        };
    }
    let receipt = VideoReceipt::from_path(&path);
    jobs.complete(job_id, path);
    Ok(Some(receipt))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedSubtitleVideoRequest {
    id: String,
    original: String,
    subtitle: String,
    video: batch_transcription::VideoMode,
    job_id: Uuid,
}

#[tauri::command]
pub async fn save_transcription_subtitle_video(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    key_store: State<'_, crate::subtitle_translation::KeyStore>,
    request: SavedSubtitleVideoRequest,
    on_progress: Channel<batch_transcription::Progress>,
) -> Result<batch_transcription::Receipt, String> {
    let (_reservation, cancel) = jobs.reserve(request.job_id, true)?;
    let source = batch_media::Source::History {
        task_id: request.id,
        name: request.original,
    };
    let job = ManualTranscriptionJob::new(
        request.job_id,
        ManualTranscriptionWork::SavedSubtitleVideo {
            subtitle: request.subtitle,
            video: request.video,
        },
        vec![source],
        &HashMap::new(),
        None,
    )?;
    queue.save_manual_transcription_job(&job)?;
    run_manual_transcription(&queue, &jobs, key_store.inner(), &job, cancel, on_progress).await
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum TrackOptions {
    Subtitle {
        format: subtitle_export::Format,
    },
    Audio {
        format: String,
        bitrate: u32,
        #[serde(rename = "audioQuality")]
        audio_quality: Option<u8>,
        loudness: Option<crate::audio_loudness::Target>,
    },
    Transcription {
        #[serde(flatten)]
        output: transcription::OutputOptions,
        language: transcription::Language,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackExportRequest {
    id: String,
    name: String,
    indices: Vec<usize>,
    job_id: Uuid,
    #[serde(flatten)]
    options: TrackOptions,
}

enum TrackPlan {
    Subtitle(Vec<subtitle_export::Output>),
    Audio(Vec<audio_export::Output>),
    Transcription(transcription::TrackOutput),
}

#[tauri::command]
pub async fn export_history_tracks(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: TrackExportRequest,
) -> Result<Option<track_export::Receipt>, String> {
    let TrackExportRequest {
        id,
        name,
        indices,
        options,
        job_id,
    } = request;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let task = queue.finished_task(&id)?;
    let (source, kind) =
        tauri::async_runtime::spawn_blocking(move || output_inventory::review_file(&task, &name))
            .await
            .map_err(|_| "无法读取成品，请刷新清单")??;
    if kind != output_inventory::ReviewKind::Media {
        return Err("请选择音频或视频成品。".into());
    }
    let media = match history_merge::inspect_output_cancellable(&source, ffprobe, &mut cancel).await
    {
        Ok(media) => media,
        Err(_) if *cancel.borrow() => return Ok(None),
        Err(error) => return Err(error),
    };
    let (label, plan) = match options {
        TrackOptions::Subtitle { format } => (
            "字幕",
            TrackPlan::Subtitle(subtitle_export::plan(&media.tracks, &indices, format)?),
        ),
        TrackOptions::Audio {
            format,
            bitrate,
            audio_quality,
            loudness,
        } => (
            "音轨",
            TrackPlan::Audio(audio_export::plan(
                &media.tracks,
                &indices,
                &format,
                bitrate,
                audio_quality,
                loudness,
            )?),
        ),
        TrackOptions::Transcription { output, language } => {
            let mut settings = queue.settings().transcription;
            settings.language = language;
            (
                "转写结果",
                TrackPlan::Transcription(transcription::TrackOutput::plan(
                    &media, &indices, output, settings,
                )?),
            )
        }
    };
    let parent = source.parent().ok_or("成品位置无效")?;
    let (send, receive) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title(format!("选择{label}保存目录"))
        .set_directory(parent)
        .pick_folder(move |path| {
            let _ = send.send(path);
        });
    let choice = tokio::select! {
        biased;
        _ = cancel.changed() => return Ok(None),
        choice = receive => choice.map_err(|_| "无法打开保存对话框。")?,
    };
    let Some(path) = choice else { return Ok(None) };
    let path = path.into_path().map_err(|_| "请选择本机的保存目录。")?;
    let result = match plan {
        TrackPlan::Subtitle(outputs) => {
            subtitle_export::export(&source, &path, &outputs, ffmpeg, &mut cancel)
                .await
                .map(|folder| {
                    (
                        folder,
                        outputs.into_iter().map(|output| output.name).collect(),
                    )
                })
        }
        TrackPlan::Audio(outputs) => {
            audio_export::export(&source, &path, &outputs, ffmpeg, &mut cancel)
                .await
                .map(|folder| {
                    (
                        folder,
                        outputs.into_iter().map(|output| output.name).collect(),
                    )
                })
        }
        TrackPlan::Transcription(output) => {
            output.export(&source, &path, ffmpeg, cancel.clone()).await
        }
    };
    let (folder, files) = match result {
        Ok(result) => result,
        Err(_) if *cancel.borrow() => return Ok(None),
        Err(error) => return Err(error),
    };
    let receipt = track_export::Receipt {
        directory: folder.to_string_lossy().into_owned(),
        files,
    };
    jobs.complete(job_id, folder);
    Ok(Some(receipt))
}

#[tauri::command]
pub async fn prepare_history_transcription(
    queue: State<'_, Queue>,
    ids: Vec<String>,
) -> Result<batch_media::Discovery, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || batch_media::discover(&queue, ids))
        .await
        .map_err(|_| "无法核对历史成品。")?
}

#[tauri::command]
pub async fn prepare_history_delivery(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    batch_id: Option<String>,
) -> Result<history_delivery::Preview, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        history_delivery::preview(&queue, ids, batch_id.as_deref())
    })
    .await
    .map_err(|_| "无法核对历史成品。")?
}

#[tauri::command]
pub async fn prepare_history_playlist(
    queue: State<'_, Queue>,
    ids: Vec<String>,
) -> Result<history_playlist::Preview, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || history_playlist::preview(&queue, ids))
        .await
        .map_err(|_| "无法核对播放清单的成品。")?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistRequest {
    files: Vec<history_playlist::Selection>,
    relative: bool,
    job_id: Uuid,
}

#[tauri::command]
pub async fn export_history_playlist(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: PlaylistRequest,
) -> Result<Option<VideoReceipt>, String> {
    history_playlist::validate(&request.files)?;
    let (reservation, mut cancel) = jobs.begin(request.job_id)?;
    let directory = queue.settings().destination;
    let Some(path) = select_new_output(
        &app,
        &window,
        Some(Path::new(&directory)),
        "保存播放清单",
        "QuickDownload-播放清单.m3u8".into(),
        "m3u8",
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        match history_playlist::export(&queue, &request.files, &path, request.relative, &cancel) {
            Ok(()) => {
                let receipt = VideoReceipt::from_path(&path);
                reservation.jobs.complete(request.job_id, path);
                Ok(Some(receipt))
            }
            Err(_) if *cancel.borrow() => Ok(None),
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|_| "导出播放清单中断。")?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryRequest {
    files: Vec<history_delivery::Selection>,
    include_links: bool,
    job_id: Uuid,
    batch_id: Option<String>,
    batch_task_ids: Option<Vec<String>>,
}

#[tauri::command]
pub async fn export_history_delivery(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: DeliveryRequest,
    on_progress: Channel<history_delivery::Progress>,
) -> Result<Option<history_delivery::Receipt>, String> {
    history_delivery::validate(&request.files, request.batch_id.as_deref())?;
    if request.batch_task_ids.is_some() && request.batch_id.is_none() {
        return Err("缺少筛选成品所属的批次。".into());
    }
    let file_name = if let Some(id) = request.batch_id.as_deref() {
        let title = queue
            .download_batch_title(id)
            .ok_or("此批次已移除，请刷新批次结果。")?;
        let title = crate::engine::safe_component(&title);
        if request.batch_task_ids.is_some() {
            format!("QuickDownload-{title}-筛选成品.zip")
        } else {
            format!("QuickDownload-{title}.zip")
        }
    } else {
        "QuickDownload-成品.zip".into()
    };
    let (reservation, mut cancel) = jobs.begin(request.job_id)?;
    let directory = queue.settings().destination;
    let Some(path) = select_new_output(
        &app,
        &window,
        Some(Path::new(&directory)),
        "保存成品 ZIP",
        file_name,
        "zip",
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let queue = queue.inner().clone();
    let worker_cancel = cancel.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let batch = request
            .batch_id
            .as_deref()
            .map(|id| history_delivery::BatchScope {
                id,
                task_ids: request.batch_task_ids.as_deref(),
            });
        let result = history_delivery::export(
            &queue,
            request.files,
            &path,
            request.include_links,
            batch,
            worker_cancel,
            |update| {
                let _ = on_progress.send(update);
            },
        );
        if result.is_ok() {
            reservation.jobs.complete(request.job_id, path);
        }
        result
    })
    .await
    .map_err(|_| "导出成品 ZIP 中断。")?;
    match result {
        Ok(receipt) => Ok(Some(receipt)),
        Err(_) if *cancel.borrow() => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyDeliveryRequest {
    job_id: Uuid,
    exported_job_id: Option<Uuid>,
}

#[tauri::command]
pub async fn verify_history_delivery(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: VerifyDeliveryRequest,
    on_progress: Channel<history_delivery::Progress>,
) -> Result<Option<history_delivery::Verification>, String> {
    let (reservation, mut cancel) = jobs.begin(request.job_id)?;
    let path = if let Some(id) = request.exported_job_id {
        jobs.completed_path(id).ok_or("请重新选择要校验的 ZIP。")?
    } else {
        let (send, receive) = oneshot::channel();
        app.dialog()
            .file()
            .set_parent(&window)
            .set_title("选择要校验的成品 ZIP")
            .set_directory(queue.settings().destination)
            .add_filter("ZIP", &["zip"])
            .pick_file(move |path| {
                let _ = send.send(path);
            });
        let chosen = tokio::select! {
            biased;
            _ = cancel.changed() => return Ok(None),
            choice = receive => choice.map_err(|_| "无法打开 ZIP 文件选择器。")?,
        };
        let Some(chosen) = chosen else {
            return Ok(None);
        };
        chosen.into_path().map_err(|_| "请选择本地 ZIP 文件。")?
    };
    let worker_cancel = cancel.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let _reservation = reservation;
        history_delivery::verify(&path, worker_cancel, |update| {
            let _ = on_progress.send(update);
        })
    })
    .await
    .map_err(|_| "成品 ZIP 校验中断。")?;
    match result {
        Ok(verification) => Ok(Some(verification)),
        Err(_) if *cancel.borrow() => Ok(None),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub async fn preview_pending_move(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    destination: String,
) -> Result<PendingMovePlan, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        queue.preview_pending_move(ids, Path::new(&destination))
    })
    .await
    .map_err(|_| "核对保存位置中断。")?
}

#[tauri::command]
pub async fn move_pending_tasks(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: PendingMove,
    job_id: Uuid,
    on_progress: Channel<PendingMoveProgress>,
) -> Result<Option<PendingMoveReceipt>, String> {
    let (reservation, cancel) = jobs.begin(job_id)?;
    let queue = queue.inner().clone();
    let worker_cancel = cancel.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let _reservation = reservation;
        queue.move_pending_tasks(request, worker_cancel, |progress| {
            let _ = on_progress.send(progress);
        })
    })
    .await
    .map_err(|_| "更换保存位置中断。")?;
    match result {
        Ok(result) => Ok(Some(result)),
        Err(_) if *cancel.borrow() => Ok(None),
        Err(error) => Err(error),
    }
}

#[tauri::command]
pub async fn pick_transcription_media(
    app: AppHandle,
    window: WebviewWindow,
    jobs: State<'_, HistoryJobs>,
) -> Result<Option<batch_media::Discovery>, String> {
    let Some((discovery, local)) =
        pick_batch_media(&app, &window, "选择要转写的音频或视频").await?
    else {
        return Ok(None);
    };
    jobs.0
        .lock()
        .expect("history operation lock")
        .local_transcription_files = local;
    Ok(Some(discovery))
}

#[tauri::command]
pub(crate) async fn transcription_audio_tracks(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    source: batch_media::Source,
) -> Result<Vec<history_merge::OutputTrack>, String> {
    let local = jobs
        .0
        .lock()
        .expect("history operation lock")
        .local_transcription_files
        .clone();
    let tools = queue.tools.refreshed();
    let ffprobe = tools
        .ffprobe_path()
        .ok_or("未找到 ffprobe，请在设置中检查下载组件。")?;
    let queue = queue.inner().clone();
    let path = tauri::async_runtime::spawn_blocking(move || {
        batch_media::resolve(&queue, &source, &local)
    })
    .await
    .map_err(|_| "无法读取所选文件。")??;
    let media = history_merge::inspect_output(&path, ffprobe).await?;
    Ok(media
        .tracks
        .into_iter()
        .filter(|track| track.kind == "audio")
        .collect())
}

#[tauri::command]
pub async fn pick_audio_batch_media(
    app: AppHandle,
    window: WebviewWindow,
    jobs: State<'_, HistoryJobs>,
) -> Result<Option<batch_media::Discovery>, String> {
    let Some((discovery, local)) =
        pick_batch_media(&app, &window, "选择要导出轨道的音频或视频").await?
    else {
        return Ok(None);
    };
    jobs.0
        .lock()
        .expect("history operation lock")
        .local_track_files = local;
    Ok(Some(discovery))
}

#[tauri::command]
pub async fn prepare_batch_media_tags(
    queue: State<'_, Queue>,
    ids: Vec<String>,
) -> Result<batch_media::Discovery, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || batch_media_tags::discover(&queue, ids))
        .await
        .map_err(|_| "无法核对历史成品。")?
}

#[tauri::command]
pub async fn pick_batch_tag_media(
    app: AppHandle,
    window: WebviewWindow,
    jobs: State<'_, HistoryJobs>,
) -> Result<Option<batch_media::Discovery>, String> {
    let Some((discovery, local)) =
        pick_batch_media(&app, &window, "选择要编辑标签的音频或视频").await?
    else {
        return Ok(None);
    };
    jobs.0
        .lock()
        .expect("history operation lock")
        .local_tag_files = local;
    Ok(Some(batch_media_tags::filter_supported(discovery)))
}

async fn pick_batch_media(
    app: &AppHandle,
    window: &WebviewWindow,
    title: &str,
) -> Result<Option<(batch_media::Discovery, HashMap<Uuid, PathBuf>)>, String> {
    let (send, receive) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .add_filter("音频和视频", batch_media::LOCAL_EXTENSIONS)
        .pick_files(move |paths| {
            let _ = send.send(paths);
        });
    let Some(paths) = receive.await.map_err(|_| "无法打开媒体文件选择器。")? else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || {
        let paths = paths
            .into_iter()
            .map(|path| path.into_path().map_err(|_| "请选择电脑上的音视频文件。"))
            .collect::<Result<Vec<_>, _>>()?;
        batch_media::discover_local(paths).map(Some)
    })
    .await
    .map_err(|_| "无法核对选中的媒体文件。")?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchTranscriptionRequest {
    sources: Vec<batch_media::Source>,
    #[serde(flatten)]
    output: transcription::OutputOptions,
    video: Option<batch_transcription::VideoMode>,
    #[serde(default)]
    translate_to_chinese: bool,
    #[serde(default)]
    bilingual: bool,
    audio_stream: Option<usize>,
    language: transcription::Language,
    job_id: Uuid,
    #[serde(default)]
    use_default_destination: bool,
    #[serde(default)]
    save_next_to_source: bool,
}

async fn select_batch_folder(
    app: &AppHandle,
    window: &WebviewWindow,
    title: &str,
    directory: String,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Option<PathBuf>, String> {
    let (send, receive) = oneshot::channel();
    app.dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .set_directory(directory)
        .pick_folder(move |path| {
            let _ = send.send(path);
        });
    let choice = tokio::select! {
        biased;
        _ = cancel.changed() => return Ok(None),
        choice = receive => choice.map_err(|_| "无法打开保存对话框。")?,
    };
    choice
        .map(|path| {
            path.into_path()
                .map_err(|_| "请选择本机的保存目录。".into())
        })
        .transpose()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchMediaTagsRequest {
    sources: Vec<batch_media::Source>,
    positions: Vec<batch_media_tags::Position>,
    tags: crate::media_tags::MediaTags,
    job_id: Uuid,
    resume_job_id: Option<Uuid>,
}

#[tauri::command]
pub async fn export_batch_media_tags(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: BatchMediaTagsRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<batch_media_tags::Receipt>, String> {
    let BatchMediaTagsRequest {
        sources,
        positions,
        tags,
        job_id,
        resume_job_id,
    } = request;
    batch_media_tags::validate(&sources, &positions, &tags)?;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let local = jobs
        .0
        .lock()
        .expect("history operation lock")
        .local_tag_files
        .clone();
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let destination = if let Some(previous) = resume_job_id {
        jobs.completed_path(previous)
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(batch_media_tags::FOLDER_PREFIX))
                    && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
            })
            .ok_or("原标签副本文件夹已移动或无法访问，请恢复文件夹后重试。")?
    } else {
        let Some(folder) = select_batch_folder(
            &app,
            &window,
            "选择标签副本保存目录",
            queue.settings().destination,
            &mut cancel,
        )
        .await?
        else {
            return Ok(None);
        };
        folder
    };
    let options = batch_media_tags::ExportOptions {
        destination: &destination,
        resume: resume_job_id.is_some(),
        tags,
        ffmpeg,
        ffprobe,
        local: &local,
    };
    let receipt = batch_media_tags::export(
        queue.inner(),
        sources,
        positions,
        options,
        cancel,
        |update| {
            let _ = on_progress.send(update);
        },
    )
    .await?;
    if let Some(folder) = &receipt.directory {
        jobs.complete(job_id, PathBuf::from(folder));
    }
    Ok(Some(receipt))
}

#[tauri::command]
pub async fn prepare_history_video_batch(
    queue: State<'_, Queue>,
    ids: Vec<String>,
) -> Result<batch_video_conversion::Discovery, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || batch_video_conversion::discover(&queue, ids))
        .await
        .map_err(|_| "无法核对历史视频。")?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchVideoRequest {
    sources: Vec<batch_video_conversion::VideoSource>,
    format: editing_video::ExportFormat,
    job_id: Uuid,
}

#[tauri::command]
pub async fn convert_history_video_batch(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: BatchVideoRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<batch_video_conversion::Receipt>, String> {
    let BatchVideoRequest {
        sources,
        format,
        job_id,
    } = request;
    batch_video_conversion::validate(&sources)?;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let Some(destination) = select_batch_folder(
        &app,
        &window,
        "选择批量转换保存目录",
        queue.settings().destination,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let options = batch_video_conversion::ExportOptions {
        destination: &destination,
        format,
        ffmpeg,
        ffprobe,
    };
    let receipt = batch_video_conversion::export(&queue, sources, options, cancel, |update| {
        let _ = on_progress.send(update);
    })
    .await?;
    if let Some(folder) = &receipt.directory {
        jobs.complete(job_id, PathBuf::from(folder));
    }
    Ok(Some(receipt))
}

#[tauri::command]
pub async fn prepare_history_subtitles(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    bilingual: Option<bool>,
) -> Result<batch_media::Discovery, String> {
    let queue = queue.inner().clone();
    tokio::task::spawn_blocking(move || {
        batch_media::discover_subtitles(&queue, ids, bilingual.unwrap_or(false))
    })
    .await
    .map_err(|_| "无法读取历史字幕。")?
}

#[tauri::command]
pub async fn translate_history_subtitles(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    key_store: State<'_, crate::subtitle_translation::KeyStore>,
    sources: Vec<batch_media::Source>,
    skip_existing: bool,
    bilingual: Option<bool>,
    embedded_track: Option<usize>,
    job_id: Uuid,
    on_progress: Channel<batch_transcription::Progress>,
) -> Result<batch_transcription::Receipt, String> {
    crate::subtitle_translation::history::validate_sources(&sources)?;
    if embedded_track.is_some() && sources.len() != 1 {
        return Err("翻译内嵌字幕时请选择一个成品。".into());
    }
    let (_reservation, cancel) = jobs.reserve(job_id, true)?;
    let job = ManualTranscriptionJob::new(
        job_id,
        ManualTranscriptionWork::Translation {
            skip_existing,
            bilingual: bilingual.unwrap_or(false),
            embedded_track,
        },
        sources,
        &HashMap::new(),
        None,
    )?;
    queue.save_manual_transcription_job(&job)?;
    run_manual_transcription(&queue, &jobs, key_store.inner(), &job, cancel, on_progress).await
}

#[tauri::command]
pub async fn transcribe_history_batch(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    key_store: State<'_, crate::subtitle_translation::KeyStore>,
    request: BatchTranscriptionRequest,
    on_progress: Channel<batch_transcription::Progress>,
) -> Result<Option<batch_transcription::Receipt>, String> {
    let BatchTranscriptionRequest {
        sources,
        output,
        video,
        translate_to_chinese,
        bilingual,
        audio_stream,
        language,
        job_id,
        use_default_destination,
        save_next_to_source,
    } = request;
    batch_media::validate_sources(&sources)?;
    if audio_stream.is_some() && sources.len() != 1 {
        return Err("指定音轨时请选择一个音视频文件。".into());
    }
    let (_reservation, mut cancel) = jobs.reserve(job_id, true)?;
    let local = jobs
        .0
        .lock()
        .expect("history operation lock")
        .local_transcription_files
        .clone();
    let destination = if save_next_to_source {
        None
    } else {
        let default = queue.settings().destination;
        let directory = if use_default_destination {
            let directory = PathBuf::from(default);
            if !directory.is_absolute() {
                return Err("默认保存位置无效。请选目录并转写。".into());
            }
            tokio::fs::create_dir_all(&directory)
                .await
                .map_err(|_| "无法使用默认保存位置。请选目录并转写。")?;
            directory
        } else {
            let Some(directory) =
                select_batch_folder(&app, &window, "选择批量转写保存目录", default, &mut cancel)
                    .await?
            else {
                return Ok(None);
            };
            directory
        };
        Some(
            tempfile::Builder::new()
                .prefix("批量转写-")
                .tempdir_in(directory)
                .map_err(|_| "无法创建批量转写文件夹。")?,
        )
    };
    let work = ManualTranscriptionWork::Transcription {
        output,
        video,
        translate_to_chinese,
        bilingual,
        audio_stream,
        language,
    };
    let job = ManualTranscriptionJob::new(
        job_id,
        work,
        sources,
        &local,
        destination
            .as_ref()
            .map(|directory| directory.path().to_path_buf()),
    )?;
    queue.save_manual_transcription_job(&job)?;
    if let Some(directory) = destination {
        let _ = directory.keep();
    }
    run_manual_transcription(&queue, &jobs, key_store.inner(), &job, cancel, on_progress)
        .await
        .map(Some)
}

#[tauri::command]
pub fn list_manual_transcription_jobs(
    queue: State<'_, Queue>,
) -> Result<Vec<ManualTranscriptionSummary>, String> {
    queue.list_manual_transcription_jobs()
}

#[tauri::command]
pub async fn resume_manual_transcription_job(
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    key_store: State<'_, crate::subtitle_translation::KeyStore>,
    job_id: Uuid,
    original_language: Option<bool>,
    on_progress: Channel<batch_transcription::Progress>,
) -> Result<batch_transcription::Receipt, String> {
    let (_reservation, cancel) = jobs.reserve(job_id, true)?;
    let job = queue.resume_manual_transcription_job(job_id, original_language.unwrap_or_default())?;
    run_manual_transcription(&queue, &jobs, key_store.inner(), &job, cancel, on_progress).await
}

#[tauri::command]
pub fn reveal_manual_transcription_file(
    app: AppHandle,
    queue: State<'_, Queue>,
    job_id: Uuid,
    source_index: usize,
    file_index: usize,
) -> Result<(), String> {
    let path = queue.manual_transcription_file(job_id, source_index, file_index)?;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|error| format!("无法定位成品。{error}"))
}

#[tauri::command]
pub async fn replace_local_manual_transcription_source(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    job_id: Uuid,
    local_id: Uuid,
) -> Result<bool, String> {
    let (name, previous) = queue.local_manual_transcription_source(job_id, local_id)?;
    let (send, receive) = oneshot::channel();
    let mut picker = app
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(format!("为「{name}」重新选择音频或视频"))
        .add_filter("音频和视频", batch_media::LOCAL_EXTENSIONS);
    if let Some(parent) = previous.parent().filter(|parent| parent.is_dir()) {
        picker = picker.set_directory(parent);
    }
    picker.pick_file(move |selection| {
        let _ = send.send(selection);
    });
    let Some(selection) = receive.await.map_err(|_| "无法打开媒体文件选择器。")? else {
        return Ok(false);
    };
    let file = selection
        .into_path()
        .map_err(|_| "请选择电脑上的音视频文件。")?;
    let queue = queue.inner().clone();
    tokio::task::spawn_blocking(move || {
        queue.replace_local_manual_transcription_source(job_id, local_id, &previous, file)
    })
    .await
    .map_err(|_| "无法核对选中的媒体文件。")??;
    Ok(true)
}

#[tauri::command]
pub fn remove_manual_transcription_job(
    queue: State<'_, Queue>,
    job_id: Uuid,
) -> Result<(), String> {
    queue.remove_manual_transcription_job(job_id)
}

async fn run_manual_transcription(
    queue: &Queue,
    jobs: &HistoryJobs,
    key_store: &crate::subtitle_translation::KeyStore,
    job: &ManualTranscriptionJob,
    cancel: watch::Receiver<bool>,
    on_progress: Channel<batch_transcription::Progress>,
) -> Result<batch_transcription::Receipt, String> {
    let result = process_manual_transcription(queue, key_store, job, cancel.clone(), |progress| {
        let _ = on_progress.send(progress);
    })
    .await;
    let failures = result
        .as_ref()
        .ok()
        .into_iter()
        .flat_map(|receipt| &receipt.results)
        .filter_map(|outcome| {
            outcome
                .error
                .clone()
                .map(|error| (outcome.source.clone(), error))
        });
    let stopped = *cancel.borrow();
    queue.finish_manual_transcription_job(
        job.id,
        stopped,
        jobs.shutting_down(),
        result.as_ref().err().cloned(),
        failures,
    )?;
    let work = match job.work {
        ManualTranscriptionWork::Transcription { .. }
        | ManualTranscriptionWork::SavedSubtitleVideo { .. } => {
            task_notifications::Work::Transcription
        }
        ManualTranscriptionWork::Translation { .. } => task_notifications::Work::Translation,
    };
    match &result {
        Ok(receipt) => task_notifications::report_receipt(queue, work, receipt),
        Err(_) if !stopped => queue.report_task_outcome(work, false),
        Err(_) => {}
    }
    result
}

async fn process_manual_transcription(
    queue: &Queue,
    key_store: &crate::subtitle_translation::KeyStore,
    job: &ManualTranscriptionJob,
    cancel: watch::Receiver<bool>,
    progress: impl Fn(batch_transcription::Progress) + Sync,
) -> Result<batch_transcription::Receipt, String> {
    use crate::subtitle_translation::{history, Translator};

    let sources = job.pending_sources();
    let manual_job = Some(batch_transcription::ManualJob {
        id: job.id,
        completed: job.saved_count(),
    });
    let translator = |include_original_option| async move {
        let store = key_store.clone();
        let key = tokio::task::spawn_blocking(move || store.read())
            .await
            .map_err(|_| "无法读取 DeepSeek 配置。")??
            .ok_or(if include_original_option {
                "请先配置 DeepSeek API 密钥，或选择保留原声语言。"
            } else {
                "请先配置 DeepSeek API 密钥。"
            })?;
        Translator::new(key)
    };
    match job.work.clone() {
        ManualTranscriptionWork::SavedSubtitleVideo { subtitle, video } => {
            let [source] = sources.as_slice() else {
                return Err("请选择一个原视频。".into());
            };
            let tools = queue.tools.refreshed();
            let mut cancel = cancel;
            let result = batch_transcription::video_from_saved_subtitle(
                queue,
                source,
                &subtitle,
                video,
                tools.ffmpeg_tools()?,
                &mut cancel,
                Some(job.id),
                progress,
            )
            .await;
            let output = match result {
                Ok(output) => output,
                Err(_) if *cancel.borrow() => {
                    return Ok(batch_transcription::Receipt {
                        directory: None,
                        results: Vec::new(),
                        files: Vec::new(),
                        cancelled: true,
                    })
                }
                Err(error) => return Err(error),
            };
            Ok(batch_transcription::Receipt {
                directory: None,
                results: vec![batch_transcription::Outcome {
                    source: source.clone(),
                    output: Some(transcription::output_name(&output)),
                    transcript: None,
                    output_index: Some(0),
                    transcript_index: None,
                    error: None,
                }],
                files: vec![output],
                cancelled: false,
            })
        }
        ManualTranscriptionWork::Translation {
            skip_existing,
            bilingual,
            embedded_track,
        } => {
            let translator = translator(false).await?.with_bilingual(bilingual);
            Ok(history::export(
                queue,
                sources,
                skip_existing,
                embedded_track,
                manual_job,
                &translator,
                cancel,
                progress,
            )
            .await)
        }
        ManualTranscriptionWork::Transcription {
            output,
            video,
            translate_to_chinese,
            bilingual,
            audio_stream,
            language,
        } => {
            let mut whisper = queue.settings().transcription;
            whisper.language = language;
            if !whisper.is_configured() {
                return Err("请先启用语音转写。".into());
            }
            whisper.validate()?;
            let translator = if translate_to_chinese {
                Some(translator(true).await?.with_bilingual(bilingual))
            } else {
                None
            };
            let tools = queue.tools.refreshed();
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
            let destination = job.destination();
            if destination.is_some_and(|path| !path.is_dir()) {
                return Err("保存位置暂不可用。连接磁盘后可继续转写。".into());
            }
            let local = job.local_files();
            let options = batch_transcription::ExportOptions {
                destination,
                automatic_completed: None,
                manual_job,
                settings: &whisper,
                output,
                video,
                translator: translator.as_ref(),
                audio_stream,
                ffmpeg,
                ffprobe,
                local: &local,
            };
            batch_transcription::export(queue, sources, options, cancel, progress).await
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchAudioRequest {
    sources: Vec<batch_media::Source>,
    #[serde(flatten)]
    audio: batch_track_export::AudioOptions,
    job_id: Uuid,
}

#[tauri::command]
pub async fn export_audio_batch(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: BatchAudioRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<batch_track_export::Receipt>, String> {
    let BatchAudioRequest {
        sources,
        audio,
        job_id,
    } = request;
    export_track_batch(
        app,
        window,
        queue,
        jobs,
        BatchTrackRequest {
            sources,
            tracks: batch_track_export::TrackOptions::Audio(audio),
            job_id,
        },
        on_progress,
    )
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchTrackRequest {
    sources: Vec<batch_media::Source>,
    #[serde(flatten)]
    tracks: batch_track_export::TrackOptions,
    job_id: Uuid,
}

#[tauri::command]
pub async fn export_track_batch(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    jobs: State<'_, HistoryJobs>,
    request: BatchTrackRequest,
    on_progress: Channel<batch_media::Progress>,
) -> Result<Option<batch_track_export::Receipt>, String> {
    let BatchTrackRequest {
        sources,
        tracks,
        job_id,
    } = request;
    batch_media::validate_sources(&sources)?;
    tracks.validate()?;
    let (_reservation, mut cancel) = jobs.begin(job_id)?;
    let local = jobs
        .0
        .lock()
        .expect("history operation lock")
        .local_track_files
        .clone();
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let Some(destination) = select_batch_folder(
        &app,
        &window,
        &format!("选择批量{}保存目录", tracks.label()),
        queue.settings().destination,
        &mut cancel,
    )
    .await?
    else {
        return Ok(None);
    };
    let options = batch_track_export::ExportOptions {
        destination: &destination,
        tracks,
        ffmpeg,
        ffprobe,
        local: &local,
    };
    let receipt = batch_track_export::export(queue.inner(), sources, options, cancel, |update| {
        let _ = on_progress.send(update);
    })
    .await?;
    if let Some(folder) = &receipt.directory {
        jobs.complete(job_id, PathBuf::from(folder));
    }
    Ok(Some(receipt))
}

#[tauri::command]
pub fn reveal_history_track_export(
    app: AppHandle,
    jobs: State<'_, HistoryJobs>,
    job_id: Uuid,
) -> Result<(), String> {
    let folder = jobs
        .completed_path(job_id)
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|info| info.is_dir()))
        .ok_or("找不到导出文件夹，可能已移动。")?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|_| "无法打开导出文件夹。".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_transcription_has_its_own_slot_and_is_cancelled_on_shutdown() {
        let jobs = HistoryJobs::default();
        let (export, export_cancel) = jobs.begin(Uuid::new_v4()).unwrap();
        let (transcription, transcription_cancel) = jobs.reserve(Uuid::new_v4(), true).unwrap();
        assert!(jobs.reserve(Uuid::new_v4(), true).is_err());
        assert!(jobs.begin_shutdown());
        assert!(*export_cancel.borrow() && *transcription_cancel.borrow());
        drop(export);
        assert!(jobs.running());
        drop(transcription);
        assert!(!jobs.running());
    }

    #[test]
    fn transcription_requests_accept_text_and_keep_the_extra_file_optional() {
        let single: TrackExportRequest = serde_json::from_value(serde_json::json!({
            "id": "history-task",
            "name": "课程.mp4",
            "indices": [1],
            "jobId": Uuid::new_v4(),
            "kind": "transcription",
            "language": "auto",
            "format": "txt"
        }))
        .unwrap();
        let TrackOptions::Transcription { output, .. } = single.options else {
            panic!("expected transcription options");
        };
        assert_eq!(output.format.extension(), "txt");
        assert!(!output.include_transcript);

        let batch: BatchTranscriptionRequest = serde_json::from_value(serde_json::json!({
            "sources": [{ "taskId": "history-task", "name": "课程.mp4" }],
            "jobId": Uuid::new_v4(),
            "language": "zh",
            "format": "srt",
            "includeTranscript": true
        }))
        .unwrap();
        assert_eq!(batch.output.format.extension(), "srt");
        assert!(batch.output.include_transcript);
    }

    #[test]
    fn reserves_one_job_and_only_initiates_shutdown_cancellation_once() {
        let jobs = HistoryJobs::default();
        let id = Uuid::new_v4();
        let (reservation, cancel) = jobs.begin(id).unwrap();
        assert!(jobs.running());
        assert!(jobs.begin(Uuid::new_v4()).is_err());
        assert!(!*cancel.borrow());
        drop(reservation);
        assert!(!jobs.running());
        let (reservation, _) = jobs.begin(id).unwrap();
        jobs.complete(id, PathBuf::from("merge.mp4"));
        drop(reservation);
        assert!(jobs.begin(id).is_err());
        let export = Uuid::new_v4();
        let (reservation, _) = jobs.begin(export).unwrap();
        jobs.complete(export, PathBuf::from("caption-folder"));
        drop(reservation);
        assert_eq!(jobs.completed_path(id), Some(PathBuf::from("merge.mp4")));
        assert_eq!(
            jobs.completed_path(export),
            Some(PathBuf::from("caption-folder"))
        );
        let clips = Uuid::new_v4();
        let (reservation, _) = jobs.begin(clips).unwrap();
        jobs.complete_outputs(
            clips,
            vec![PathBuf::from("clip-01.mp4"), PathBuf::from("clip-02.mp4")],
        );
        drop(reservation);
        assert_eq!(
            jobs.completed_path_at(clips, 1),
            Some(PathBuf::from("clip-02.mp4"))
        );
        assert_eq!(jobs.completed_path_at(clips, 2), None);
        let (_reservation, cancel) = jobs.begin(Uuid::new_v4()).unwrap();
        assert!(jobs.begin_shutdown());
        assert!(*cancel.borrow());
        assert!(!jobs.begin_shutdown());
        assert!(jobs.begin(Uuid::new_v4()).is_err());
    }

    #[test]
    fn validates_the_save_extension_and_preserves_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let name = directory.path().join("合并结果");
        let output = validate_destination(name, "mp4").unwrap();
        assert_eq!(output.extension().unwrap(), "mp4");
        fs::write(&output, b"keep existing content").unwrap();
        assert!(validate_destination(output.clone(), "mp4").is_err());
        assert!(validate_destination(output.clone(), "mkv").is_err());
        assert_eq!(fs::read(output).unwrap(), b"keep existing content");
    }
}
