#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod advanced;
mod app_release;
mod archive;
mod audio_export;
mod audio_loudness;
mod audio_render;
mod automatic_transcription;
mod batch_import;
mod batch_media;
mod batch_media_tags;
mod batch_result;
mod batch_track_export;
mod batch_transcription;
mod batch_video_conversion;
mod browser_extension;
mod browser_launch;
mod chapter_export;
mod clips;
mod connection;
mod cover_preview;
mod diagnostics;
mod download_drafts;
mod editing_video;
mod engine;
mod engine_update;
mod external_links;
mod extractor_arguments;
mod file_times;
mod history_clips;
mod history_delivery;
mod history_export;
mod history_frames;
mod history_merge;
mod history_playlist;
mod history_relink;
mod http_accelerator;
mod live_recording;
mod media_fixup;
mod media_metadata;
mod media_source;
mod media_tags;
mod merge_history_command;
mod model;
mod network_retry;
mod original_media;
mod output_folders;
mod output_inventory;
mod pack_audio;
mod plan_review;
mod playlist;
mod playlist_catalog;
mod portable_file;
mod power;
mod preset_file;
mod publication_dates;
mod queue;
mod replay_chat;
mod replay_chat_archive;
mod saved_playlist;
mod segment_removal;
mod selection;
mod saved_video_audio;
mod site_limits;
mod size_limits;
#[cfg(test)]
mod smoke;
mod source_comments;
mod source_cover;
mod source_fragments;
mod source_shortcut;
mod source_tracks;
mod subscription_file;
mod subscriptions;
mod subtitle_attach;
mod subtitle_export;
mod subtitle_formats;
mod subtitle_translation;
mod task_file;
mod task_notifications;
mod track_export;
mod transcription;
mod transcription_setup;
mod video_password;

use engine::{ToolStatus, Tools};
use engine_update::EngineUpdater;
use history_export::{finished_tasks, write_export, ExportFormat};
use model::{BatchMergeRequest, DownloadOptions, MediaItem, Settings, Snapshot};
use playlist::{
    LinkAnalysis, PlaylistPage, PlaylistRange, PlaylistSelection, PlaylistSelectionResult,
};
use queue::{BatchOptions, EnqueuePreview, EnqueueResult, Queue};
use std::{path::Path, time::Duration};
use subscriptions::{NewSubscription, SubscriptionRules, SubscriptionView};
use tauri::{AppHandle, Manager, State, WebviewWindow};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct AppSnapshot {
    #[serde(flatten)]
    queue: Option<Snapshot>,
    revision: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    task_progress: Vec<queue::TaskProgress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_links: Option<external_links::Status>,
}

#[tauri::command]
fn get_snapshot(
    queue: State<'_, Queue>,
    inbox: State<'_, external_links::Inbox>,
    revision: Option<u64>,
) -> AppSnapshot {
    let (revision, mut snapshot, task_progress) = queue.snapshot_update(revision);
    if let Some(snapshot) = &mut snapshot {
        prepare_snapshot(snapshot);
    }
    AppSnapshot {
        queue: snapshot,
        revision,
        task_progress,
        external_links: inbox.status(),
    }
}

fn prepare_snapshot(snapshot: &mut Snapshot) {
    for task in &mut snapshot.tasks {
        task.site_limit_retry_available = queue::can_retry_site_limit(task);
        task.network_retry_available = queue::can_retry_transient_network(task);
        task.failure_summary = (task.status == model::Status::Failed)
            .then(|| queue::retry_trace(task).failure_summary());
        task.diagnostics = None;
        task.automatic_transcription_checkpoints.clear();
        if matches!(
            task.status,
            model::Status::Waiting | model::Status::Paused | model::Status::Failed
        ) {
            task.rate_limited_until = site_limits::deadline(&snapshot.site_limits, task);
        }
    }
    snapshot.site_limits.clear();
}

#[tauri::command]
fn get_external_links(
    inbox: State<'_, external_links::Inbox>,
) -> Result<Vec<external_links::ExternalLink>, String> {
    inbox.links()
}

#[tauri::command]
fn dismiss_external_links(
    inbox: State<'_, external_links::Inbox>,
    ids: Vec<i64>,
    clear_rejected: bool,
) -> Result<(), String> {
    inbox.dismiss(&ids, clear_rejected)
}

#[tauri::command]
async fn store_external_link_batch(
    app: AppHandle,
    links: Vec<external_links::IncomingLink>,
) -> Result<external_links::ImportReceipt, String> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<external_links::Inbox>().store_batch(links)
    })
    .await
    .map_err(|_| "保存批量链接时中断")?
}

#[tauri::command]
async fn import_external_links(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<external_links::ImportReceipt>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导入链接清单")
        .add_filter("链接清单与来源快捷方式", batch_import::LINK_EXTENSIONS)
        .pick_files(move |paths| {
            let _ = send.send(paths);
        });
    let Some(paths) = receive.await.map_err(|_| "无法打开链接文件选择器")? else {
        return Ok(None);
    };
    let paths = paths
        .into_iter()
        .map(|path| path.into_path())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "请选择本地链接文件")?;
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<external_links::Inbox>().import(&paths)
    })
    .await
    .map_err(|_| "导入链接清单时中断")?
    .map(Some)
}

#[tauri::command]
async fn export_external_links(
    app: AppHandle,
    window: WebviewWindow,
    ids: Vec<i64>,
) -> Result<Option<usize>, String> {
    let worker = app.clone();
    let (count, content) = tauri::async_runtime::spawn_blocking(move || {
        worker.state::<external_links::Inbox>().export_csv(ids)
    })
    .await
    .map_err(|_| "生成链接清单时中断")??;
    save_transfer_file(
        app,
        window,
        "导出链接清单",
        "QuickDownload-inbox.csv",
        task_file::PlanFormat::Csv,
        content,
    )
    .await
    .map(|saved| saved.then_some(count))
}

#[tauri::command]
fn task_diagnostics(
    queue: State<'_, Queue>,
    id: String,
) -> Result<diagnostics::DiagnosticReport, String> {
    queue.task_diagnostics(&id)
}

#[tauri::command]
fn get_tools(queue: State<'_, Queue>) -> ToolStatus {
    queue.tools.refreshed().status()
}

#[tauri::command]
async fn check_wechat_channels_service(
    port: u16,
) -> Result<engine::wechat_channels::ServiceStatus, String> {
    engine::wechat_channels::check_service(port).await
}

#[tauri::command]
async fn test_wechat_channels_share(
    url: String,
    connection: connection::Connection,
) -> Result<engine::wechat_channels::ShareTest, String> {
    engine::wechat_channels::test_share(&url, &connection).await
}

#[tauri::command]
async fn set_aria2_path(
    queue: State<'_, Queue>,
    path: Option<String>,
) -> Result<ToolStatus, String> {
    http_accelerator::set_local(queue.tools.data_dir(), path).await?;
    Ok(queue.tools.refreshed().status())
}

#[tauri::command]
async fn install_aria2(
    queue: State<'_, Queue>,
    on_progress: tauri::ipc::Channel<http_accelerator::InstallProgress>,
) -> Result<ToolStatus, String> {
    let connection = queue.settings().connection;
    http_accelerator::install(queue.tools.data_dir(), &connection, |event| {
        let _ = on_progress.send(event);
    })
    .await?;
    Ok(queue.tools.refreshed().status())
}

#[tauri::command]
fn engine_reference(queue: State<'_, Queue>) -> Result<String, String> {
    queue.tools.refreshed().command_line_reference()
}

#[tauri::command]
async fn engine_extractor_catalog(
    queue: State<'_, Queue>,
) -> Result<engine::extractor_catalog::Catalog, String> {
    queue.tools.refreshed().extractor_catalog().await
}

#[tauri::command]
async fn engine_cache_usage(queue: State<'_, Queue>) -> Result<engine::cache::CacheUsage, String> {
    queue.tools.cache_usage().await
}

#[tauri::command]
async fn clear_engine_cache(queue: State<'_, Queue>) -> Result<engine::cache::CacheUsage, String> {
    queue.tools.clear_cache().await
}

#[tauri::command]
async fn video_password_status(
    queue: State<'_, Queue>,
    url: String,
) -> Result<video_password::Status, String> {
    let passwords = queue.tools.video_passwords.clone();
    tokio::task::spawn_blocking(move || passwords.status(&url))
        .await
        .map_err(|_| "无法查看作品密码状态。")?
}

#[tauri::command]
async fn set_video_password(
    queue: State<'_, Queue>,
    url: String,
    password: Option<String>,
    remember: bool,
) -> Result<video_password::Status, String> {
    let passwords = queue.tools.video_passwords.clone();
    tokio::task::spawn_blocking(move || passwords.set(&url, password, remember))
        .await
        .map_err(|_| "无法更新作品密码。")?
}

#[tauri::command]
async fn match_engine_extractor(
    queue: State<'_, Queue>,
    url: String,
) -> Result<engine::extractor_catalog::LinkMatch, String> {
    let connection = queue.settings().connection;
    queue
        .tools
        .refreshed()
        .match_extractor(&url, &connection)
        .await
}

#[tauri::command]
async fn import_batch_links(
    app: AppHandle,
    window: WebviewWindow,
    workbooks: State<'_, batch_import::WorkbookImports>,
) -> Result<Option<batch_import::LinkFile>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导入链接文件")
        .add_filter("链接文件", batch_import::EXTENSIONS)
        .pick_files(move |paths| {
            let _ = send.send(paths);
        });
    let Some(paths) = receive.await.map_err(|_| "无法打开链接文件选择器")? else {
        return Ok(None);
    };
    let paths = paths
        .into_iter()
        .map(|path| path.into_path())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "请选择本地链接文件")?;
    let workbooks = workbooks.inner().clone();
    tauri::async_runtime::spawn_blocking(move || batch_import::open_files(&paths, &workbooks))
        .await
        .map_err(|error| format!("无法导入链接文件。{error}"))?
        .map(Some)
}

#[tauri::command]
async fn import_source_info_links(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<batch_import::source_info::SourceInfoImport>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导入 yt-dlp 来源信息")
        .add_filter("来源信息 JSON", &["json"])
        .pick_files(move |paths| {
            let _ = send.send(paths);
        });
    let Some(paths) = receive.await.map_err(|_| "无法打开来源信息文件选择器")? else {
        return Ok(None);
    };
    let paths = paths
        .into_iter()
        .map(|path| path.into_path())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "请选择本地来源信息文件")?;
    tauri::async_runtime::spawn_blocking(move || batch_import::source_info::recover(&paths))
        .await
        .map_err(|_| "解析来源信息中断")?
        .map(Some)
}

#[tauri::command]
async fn inspect_batch_workbook(
    workbooks: State<'_, batch_import::WorkbookImports>,
    request: batch_import::WorkbookRequest,
) -> Result<batch_import::WorkbookPreview, String> {
    let workbooks = workbooks.inner().clone();
    tauri::async_runtime::spawn_blocking(move || workbooks.inspect(request))
        .await
        .map_err(|_| "读取工作表中断")?
}

#[tauri::command]
async fn close_batch_workbook(
    workbooks: State<'_, batch_import::WorkbookImports>,
    import_id: String,
) -> Result<(), String> {
    let workbooks = workbooks.inner().clone();
    tauri::async_runtime::spawn_blocking(move || workbooks.close(&import_id))
        .await
        .map_err(|_| "关闭工作簿中断".into())
}

#[tauri::command]
async fn import_download_presets(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<preset_file::PresetImport>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导入下载预设")
        .add_filter("QuickDownload 预设", &["json"])
        .pick_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开预设选择器")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本机预设文件")?;
    tauri::async_runtime::spawn_blocking(move || preset_file::read_import(&path))
        .await
        .map_err(|error| format!("无法导入预设。{error}"))?
        .map(Some)
}

#[tauri::command]
async fn export_download_presets(
    app: AppHandle,
    window: WebviewWindow,
    presets: Vec<preset_file::PortablePreset>,
) -> Result<Option<usize>, String> {
    let count = presets.len();
    let content = preset_file::encode(presets)?;
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导出下载预设")
        .set_file_name("QuickDownload-presets.json")
        .add_filter("QuickDownload 预设", &["json"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开预设保存对话框")? else {
        return Ok(None);
    };
    let path = path
        .into_path()
        .map_err(|_| "请选择本机文件作为预设导出位置")?;
    tauri::async_runtime::spawn_blocking(move || preset_file::write_export(&path, &content))
        .await
        .map_err(|error| format!("无法导出预设。{error}"))??;
    Ok(Some(count))
}

#[tauri::command]
async fn analyze_links(
    queue: State<'_, Queue>,
    inbox: State<'_, external_links::Inbox>,
    urls: Vec<String>,
    positions: Option<Vec<usize>>,
    inbox_ids: Option<Vec<Option<i64>>>,
) -> Result<LinkAnalysis, String> {
    if inbox_ids.as_ref().is_some_and(|ids| {
        ids.len() != urls.len() || ids.iter().flatten().any(|id| *id <= 0)
    }) {
        return Err("收件箱链接编号无效。".into());
    }
    let inbox_sources = inbox_ids.map(|ids| urls.iter().cloned().zip(ids).collect::<Vec<_>>());
    let retry_positions = inbox_sources
        .as_ref()
        .and(positions.as_deref())
        .map(<[_]>::to_vec);
    let mut analysis = queue
        .tools
        .refreshed()
        .analyze_links(
            urls,
            positions,
            &queue.settings().connection,
            Some(queue.inner()),
        )
        .await?;
    if let Some(sources) = inbox_sources {
        if inbox
            .record_analysis(&sources, retry_positions.as_deref(), &analysis.failures)
            .is_err()
        {
            analysis.result.warnings.push("无法更新收件箱的解析状态。".into());
        }
    }
    Ok(analysis)
}

#[tauri::command]
async fn batch_media_details(
    queue: State<'_, Queue>,
    items: Vec<MediaItem>,
) -> Result<engine::MediaDetailsReport, String> {
    queue
        .tools
        .refreshed()
        .batch_media_details(items, &queue.settings().connection, Some(queue.inner()))
        .await
}

#[tauri::command]
async fn hls_sections(
    queue: State<'_, Queue>,
    item: MediaItem,
) -> Result<Vec<engine::HlsSection>, queue::SiteRequestError> {
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    let url = item.url.clone();
    queue
        .gate_site_request(&url, tools.hls_sections(item, &connection), |_| &[])
        .await
}

#[tauri::command]
async fn preview_source_cover(
    queue: State<'_, Queue>,
    source: String,
    url: String,
) -> Result<cover_preview::Preview, String> {
    let connection = queue.settings().connection;
    Ok(cover_preview::preview(&source, &url, &connection).await)
}

#[tauri::command]
async fn refresh_source_cover_urls(
    queue: State<'_, Queue>,
    item: MediaItem,
) -> Result<Vec<String>, queue::SiteRequestError> {
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    queue
        .gate_site_request(
            &item.url,
            tools.refresh_source_cover_urls(&item, &connection),
            |_| &[],
        )
        .await
}

#[tauri::command]
async fn list_source_covers(
    queue: State<'_, Queue>,
    item: MediaItem,
) -> Result<Vec<source_cover::SourceCover>, queue::SiteRequestError> {
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    let url = item.url.clone();
    queue
        .gate_site_request(&url, tools.source_covers(&item, &connection), |_| &[])
        .await
}

#[tauri::command]
async fn preview_source_subtitle(
    queue: State<'_, Queue>,
    item: MediaItem,
    track: model::SubtitleChoice,
) -> Result<output_inventory::Review, queue::SiteRequestError> {
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    queue
        .gate_site_request(
            &item.url,
            tools.source_subtitle_preview(&item, &track, &connection),
            |_| &[],
        )
        .await
}

#[tauri::command]
async fn analyze_playlist_page(
    queue: State<'_, Queue>,
    url: String,
    start: u32,
    end: u32,
) -> Result<PlaylistPage, queue::SiteRequestError> {
    let range = PlaylistRange::new(start, end)?;
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    let (mut page, rate_limited_until) = queue
        .gate_site_request_with_deadline(
            &url,
            tools.analyze_playlist_page(&url, range, &connection),
            |page| &page.result.warnings,
        )
        .await?;
    page.playlist.rate_limited_until = rate_limited_until;
    Ok(page)
}

#[tauri::command]
async fn analyze_playlist_selection(
    queue: State<'_, Queue>,
    url: String,
    expression: String,
    total: Option<u32>,
) -> Result<PlaylistSelectionResult, String> {
    let selection = PlaylistSelection::parse(&expression, total)?;
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    queue
        .gate_site_request(
            &url,
            tools.analyze_playlist_selection(&url, selection, &connection),
            |page| &page.result.warnings,
        )
        .await
        .map_err(|error| error.message)
}

#[tauri::command]
async fn restore_saved_playlist(
    queue: State<'_, Queue>,
    request: saved_playlist::Request,
) -> Result<saved_playlist::ResultPage, String> {
    saved_playlist::restore(&queue, request).await
}

#[tauri::command]
async fn search_media(
    queue: State<'_, Queue>,
    source: String,
    query: String,
    limit: u32,
) -> Result<engine::SearchResult, String> {
    queue
        .tools
        .refreshed()
        .search(
            &source,
            &query,
            limit,
            &queue.settings().connection,
            Some(queue.inner()),
        )
        .await
}

#[tauri::command]
async fn read_download_draft(queue: State<'_, Queue>) -> Result<Option<String>, String> {
    queue
        .read_download_draft()
        .map_err(|_| "无法读取下载草稿。".into())
}

#[tauri::command]
async fn store_download_draft(
    queue: State<'_, Queue>,
    payload: Option<String>,
) -> Result<(), String> {
    queue.store_download_draft(payload.as_deref())
}

#[tauri::command]
fn list_parked_download_drafts(
    queue: State<'_, Queue>,
) -> Result<Vec<download_drafts::DraftSummary>, String> {
    queue.parked_download_drafts()
}

#[tauri::command]
async fn remove_parked_download_drafts(
    queue: State<'_, Queue>,
    ids: Vec<i64>,
) -> Result<download_drafts::DraftRemoval, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.remove_parked_download_drafts(&ids))
        .await
        .map_err(|_| "删除暂存下载草稿时中断。")?
}

#[tauri::command]
async fn switch_download_draft(
    queue: State<'_, Queue>,
    target: Option<i64>,
    current: Option<String>,
) -> Result<download_drafts::DraftSwitch, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.switch_download_draft(target, current.as_deref()))
        .await
        .map_err(|_| "切换下载草稿时中断。")?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn enqueue(
    queue: State<'_, Queue>,
    items: Vec<MediaItem>,
    options: DownloadOptions,
    allow_duplicate: Option<bool>,
    destination_override: Option<String>,
    scheduled_at: Option<u64>,
    batch_merge: Option<BatchMergeRequest>,
    batch_failure_limit: Option<u8>,
    batch_success_limit: Option<u32>,
    batch_stop_on_archive: Option<bool>,
    batch_stop_on_filtered: Option<bool>,
) -> Result<EnqueueResult, String> {
    let allow_duplicate = allow_duplicate.unwrap_or_default();
    let destination = destination_override.as_deref().map(Path::new);
    if batch_failure_limit.is_some()
        || batch_success_limit.is_some()
        || batch_stop_on_archive == Some(true)
        || batch_stop_on_filtered == Some(true)
    {
        let allow_duplicate = allow_duplicate && batch_merge.is_none();
        queue.enqueue_items(
            items,
            options,
            destination,
            scheduled_at,
            allow_duplicate,
            BatchOptions {
                merge: batch_merge,
                failure_limit: batch_failure_limit,
                success_limit: batch_success_limit,
                stop_on_archive: batch_stop_on_archive.unwrap_or(false),
                stop_on_filtered: batch_stop_on_filtered.unwrap_or(false),
            },
        )
    } else if let Some(request) = batch_merge {
        queue.enqueue_merge(items, options, destination, scheduled_at, request)
    } else if let Some(at) = scheduled_at {
        queue.enqueue_scheduled(items, options, destination, at, allow_duplicate)
    } else if let Some(destination) = destination {
        queue.enqueue_to(items, options, destination, allow_duplicate)
    } else if allow_duplicate {
        queue.enqueue_again(items, options)
    } else {
        queue.enqueue(items, options)
    }
}

#[tauri::command]
fn enqueue_attachment_recovery(
    queue: State<'_, Queue>,
    source_id: String,
    item: MediaItem,
    options: DownloadOptions,
) -> Result<EnqueueResult, String> {
    queue.enqueue_attachment_recovery(&source_id, item, options)
}

#[tauri::command]
async fn check_library_matches(
    queue: State<'_, Queue>,
    items: Vec<queue::library_matches::Source>,
    kind: queue::library_matches::MediaKind,
) -> Result<Vec<queue::library_matches::Row>, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.library_matches(items, kind))
        .await
        .map_err(|_| "无法核对本机下载记录。")?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn preview_enqueue(
    queue: State<'_, Queue>,
    items: Vec<MediaItem>,
    options: DownloadOptions,
    allow_duplicate: Option<bool>,
    destination_override: Option<String>,
    scheduled_at: Option<u64>,
    batch_merge: Option<BatchMergeRequest>,
    batch_failure_limit: Option<u8>,
    batch_success_limit: Option<u32>,
    batch_stop_on_archive: Option<bool>,
    batch_stop_on_filtered: Option<bool>,
) -> Result<EnqueuePreview, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let destination = destination_override.as_deref().map(Path::new);
        if allow_duplicate == Some(true) && batch_merge.is_none() {
            queue.preview_copies(items, options, destination, scheduled_at)
        } else if batch_failure_limit.is_some()
            || batch_success_limit.is_some()
            || batch_stop_on_archive == Some(true)
            || batch_stop_on_filtered == Some(true)
        {
            queue.preview_items(
                items,
                options,
                destination,
                scheduled_at,
                BatchOptions {
                    merge: batch_merge,
                    failure_limit: batch_failure_limit,
                    success_limit: batch_success_limit,
                    stop_on_archive: batch_stop_on_archive.unwrap_or(false),
                    stop_on_filtered: batch_stop_on_filtered.unwrap_or(false),
                },
            )
        } else if let Some(request) = batch_merge {
            queue.preview_merge(items, options, destination, scheduled_at, request)
        } else {
            queue.preview_enqueue(items, options, destination, scheduled_at)
        }
    })
    .await
    .map_err(|error| format!("无法预览下载计划。{error}"))?
}

#[tauri::command]
async fn simulate_download_plan(
    queue: State<'_, Queue>,
    items: Vec<MediaItem>,
    options: DownloadOptions,
) -> Result<engine::SimulationReport, String> {
    let connection = queue.settings().connection;
    queue
        .tools
        .refreshed()
        .simulate_download_plan(items, options, connection, Some(queue.inner()))
        .await
}

#[tauri::command]
fn task_action(queue: State<'_, Queue>, id: String, action: String) -> Result<(), String> {
    queue.action(&id, &action)
}

#[tauri::command]
async fn restart_task_from_start(queue: State<'_, Queue>, id: String) -> Result<(), String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.action(&id, "restart_from_start"))
        .await
        .map_err(|_| "重新排队操作中断")?
}

#[tauri::command]
async fn apply_queue_selection(
    queue: State<'_, Queue>,
    ids: Vec<String>,
    action: queue::SelectionAction,
) -> Result<queue::SelectionResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.apply_selection(&ids, action))
        .await
        .map_err(|_| "批量队列操作中断")?
}

#[tauri::command]
fn reschedule_task(queue: State<'_, Queue>, id: String, scheduled_at: u64) -> Result<(), String> {
    queue.reschedule(&id, scheduled_at)
}

#[tauri::command]
fn retry_failed(queue: State<'_, Queue>, subscription_id: Option<String>) -> Result<usize, String> {
    queue.retry_failed(subscription_id.as_deref())
}

#[tauri::command]
async fn preview_guided_retries(
    queue: State<'_, Queue>,
    ids: Vec<String>,
) -> Result<queue::GuidedRetryPreview, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.preview_guided_retries(ids))
        .await
        .map_err(|_| "无法核对批量修复建议。")?
}

#[tauri::command]
async fn apply_guided_retries(
    queue: State<'_, Queue>,
    requests: Vec<queue::GuidedRetryRequest>,
) -> Result<queue::GuidedRetryResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.apply_guided_retries(requests))
        .await
        .map_err(|_| "无法应用批量修复。")?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn retry_with_options(
    queue: State<'_, Queue>,
    id: String,
    item: MediaItem,
    options: DownloadOptions,
    destination_override: Option<String>,
    use_default_destination: Option<bool>,
    scheduled_at: Option<u64>,
    replace_source: Option<bool>,
) -> Result<String, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let retry = if replace_source == Some(true) {
            Queue::replace_failed_source
        } else {
            Queue::retry_with_options
        };
        retry(
            &queue,
            &id,
            item,
            options,
            destination_override.as_deref().map(Path::new),
            use_default_destination.unwrap_or(false),
            scheduled_at,
        )
    })
    .await
    .map_err(|error| format!("无法重新排队。{error}"))?
}

#[tauri::command]
fn set_queue_paused(queue: State<'_, Queue>, paused: bool) -> Result<(), String> {
    queue.set_paused(paused)
}

#[tauri::command]
fn set_prevent_idle_sleep(queue: State<'_, Queue>, enabled: bool) -> Result<(), String> {
    queue.set_prevent_idle_sleep(enabled)
}

#[tauri::command]
fn set_task_notifications(queue: State<'_, Queue>, enabled: bool) -> Result<(), String> {
    queue.set_task_notifications(enabled)
}

#[tauri::command]
fn resume_download_batch(queue: State<'_, Queue>, id: String) -> Result<(), String> {
    queue.resume_download_batch(&id)
}

#[tauri::command]
fn save_settings(queue: State<'_, Queue>, settings: Settings) -> Result<(), String> {
    queue.save_settings(settings)
}

#[tauri::command]
async fn save_website_setting(
    queue: State<'_, Queue>,
    site: String,
    setting: connection::WebsiteSetting,
    retry_task_ids: Option<Vec<String>>,
) -> Result<queue::SelectionResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        queue.save_website_setting(&site, setting, retry_task_ids.unwrap_or_default())
    })
    .await
    .map_err(|_| "保存网站设置时操作中断")?
}

#[tauri::command]
fn website_retry_tasks(
    queue: State<'_, Queue>,
    id: String,
    kind: diagnostics::WebsiteRecovery,
) -> Vec<queue::WebsiteRetryTask> {
    queue.website_retry_tasks(&id, kind)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum RevealOutcome {
    Opened,
    ShowFiles,
}

#[tauri::command]
async fn reveal_task(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
) -> Result<RevealOutcome, String> {
    let queue = queue.inner().clone();
    let path = tauri::async_runtime::spawn_blocking(move || queue.revealable_output_path(&id))
        .await
        .map_err(|_| "无法核对成品位置。")??;
    let Some(path) = path else {
        return Ok(RevealOutcome::ShowFiles);
    };
    let opened = if path.is_dir() {
        app.opener().open_path(path.to_string_lossy(), None::<&str>)
    } else {
        app.opener().reveal_item_in_dir(&path)
    };
    match opened {
        Ok(()) => Ok(RevealOutcome::Opened),
        Err(_) if !path.exists() => Ok(RevealOutcome::ShowFiles),
        Err(error) => Err(format!("无法打开成品位置。{error}")),
    }
}

#[tauri::command]
async fn task_outputs(
    queue: State<'_, Queue>,
    id: String,
) -> Result<output_inventory::Inventory, String> {
    let task = queue.finished_task(&id)?;
    tauri::async_runtime::spawn_blocking(move || output_inventory::inventory(&task))
        .await
        .map_err(|error| format!("无法读取成品清单。{error}"))?
}

#[tauri::command]
async fn task_attachment_recovery_status(
    queue: State<'_, Queue>,
    id: String,
) -> Result<queue::AttachmentRecoveryStatus, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.attachment_recovery_status(&id))
        .await
        .map_err(|_| "无法核对补下载成品。")?
}

#[tauri::command]
async fn reveal_task_file(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
    name: String,
) -> Result<(), String> {
    let task = queue.finished_task(&id)?;
    let path = tauri::async_runtime::spawn_blocking(move || output_inventory::file(&task, &name))
        .await
        .map_err(|error| format!("无法读取成品。{error}"))??;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|error| format!("无法定位成品。{error}"))
}

#[tauri::command]
async fn open_task_cover(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
    name: String,
) -> Result<(), String> {
    let task = queue.finished_task(&id)?;
    let path = tauri::async_runtime::spawn_blocking(move || output_inventory::cover_file(&task, &name))
        .await
        .map_err(|_| "无法读取封面文件。")??;
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|error| format!("无法打开封面。{error}"))
}

#[tauri::command]
async fn review_task_output(
    queue: State<'_, Queue>,
    id: String,
    name: String,
) -> Result<output_inventory::Review, String> {
    let task = queue.finished_task(&id)?;
    let (path, kind) =
        tauri::async_runtime::spawn_blocking(move || output_inventory::review_file(&task, &name))
            .await
            .map_err(|_| "无法读取成品，请刷新清单")??;
    match kind {
        output_inventory::ReviewKind::Media => {
            let tools = queue.tools.refreshed();
            let ffprobe = tools
                .ffprobe_path()
                .ok_or("未找到 ffprobe，请在设置中检查下载组件。")?;
            let info = history_merge::inspect_output(&path, ffprobe).await?;
            Ok(output_inventory::Review::Media { info })
        }
        kind => tauri::async_runtime::spawn_blocking(move || match kind {
            output_inventory::ReviewKind::Subtitle => output_inventory::subtitle_preview(&path),
            output_inventory::ReviewKind::Source => output_inventory::source_preview(&path),
            output_inventory::ReviewKind::Description => {
                output_inventory::description_preview(&path)
            }
            output_inventory::ReviewKind::ReplayChat => Ok(output_inventory::Review::ReplayChat {
                page: replay_chat_archive::page(&path, &Default::default(), None)?,
            }),
            output_inventory::ReviewKind::Media => unreachable!("media preview uses ffprobe"),
        })
        .await
        .map_err(|_| "无法读取成品，请刷新清单")?,
    }
}

async fn extract_local_source_attachment(
    queue: &Queue,
    path: &std::path::Path,
) -> Result<history_merge::embedded_source::Extracted, String> {
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    history_merge::embedded_source::extract(path, ffmpeg, ffprobe).await
}

async fn extract_embedded_source(
    queue: &Queue,
    id: &str,
    name: String,
) -> Result<history_merge::embedded_source::Extracted, String> {
    let task = queue.finished_task(id)?;
    let (path, kind) =
        tauri::async_runtime::spawn_blocking(move || output_inventory::review_file(&task, &name))
            .await
            .map_err(|_| "无法读取成品，请刷新清单")??;
    if kind != output_inventory::ReviewKind::Media {
        return Err("请选择含有内嵌来源资料的音视频成品。".into());
    }
    extract_local_source_attachment(queue, &path).await
}

#[tauri::command]
async fn preview_embedded_source(
    queue: State<'_, Queue>,
    id: String,
    name: String,
) -> Result<output_inventory::Review, String> {
    let source = extract_embedded_source(queue.inner(), &id, name).await?;
    tauri::async_runtime::spawn_blocking(move || {
        output_inventory::embedded_source_preview(source.path())
    })
    .await
    .map_err(|_| "读取内嵌来源资料中断。")?
}

#[tauri::command]
async fn export_embedded_source(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    id: String,
    name: String,
) -> Result<bool, String> {
    let task = queue.finished_task(&id)?;
    let title = engine::safe_component(&task.item.title);
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("另存内嵌来源信息")
        .set_file_name(format!("{title}.info.json"))
        .add_filter("来源信息 JSON", &["json"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开来源信息保存框。")? else {
        return Ok(false);
    };
    let mut path = path
        .into_path()
        .map_err(|_| "请选择本机目录保存来源信息。")?;
    if path.extension().is_none() {
        path.set_extension("json");
    }
    let source = extract_embedded_source(queue.inner(), &id, name).await?;
    tauri::async_runtime::spawn_blocking(move || {
        output_inventory::embedded_source_preview(source.path())?;
        portable_file::copy_json(source.path(), &path, "来源信息 JSON")
    })
    .await
    .map_err(|_| "另存内嵌来源资料中断。")??;
    Ok(true)
}

#[tauri::command]
async fn preview_embedded_subtitle(
    queue: State<'_, Queue>,
    id: String,
    name: String,
    track: usize,
) -> Result<subtitle_export::Preview, String> {
    let task = queue.finished_task(&id)?;
    let (source, kind) =
        tauri::async_runtime::spawn_blocking(move || output_inventory::review_file(&task, &name))
            .await
            .map_err(|_| "无法读取成品，请刷新清单")??;
    if kind != output_inventory::ReviewKind::Media {
        return Err("请选择包含文字字幕的音视频成品。".into());
    }
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    subtitle_export::preview(&source, track, ffmpeg, ffprobe).await
}

fn saved_comments_file(
    task: &model::Task,
    name: &str,
) -> Result<(std::path::PathBuf, output_inventory::ReviewKind), String> {
    let (path, kind) = output_inventory::review_file(task, name)?;
    if !matches!(
        kind,
        output_inventory::ReviewKind::Source | output_inventory::ReviewKind::Media
    ) {
        return Err("请选择来源信息 JSON 或含有内嵌来源资料的音视频成品。".into());
    }
    Ok((path, kind))
}

async fn saved_comments_attachment(
    queue: &Queue,
    source: &std::path::Path,
    kind: output_inventory::ReviewKind,
) -> Result<Option<history_merge::embedded_source::Extracted>, String> {
    if kind == output_inventory::ReviewKind::Media {
        return extract_local_source_attachment(queue, source)
            .await
            .map(Some);
    }
    Ok(None)
}

#[tauri::command]
async fn read_saved_comments(
    queue: State<'_, Queue>,
    id: String,
    name: String,
    filter: source_comments::Filter,
    page: usize,
) -> Result<source_comments::Page, String> {
    let task = queue.finished_task(&id)?;
    let (source, kind) = tauri::async_runtime::spawn_blocking(move || saved_comments_file(&task, &name))
        .await
        .map_err(|_| "无法定位评论资料。")??;
    let attachment = saved_comments_attachment(queue.inner(), &source, kind).await?;
    tauri::async_runtime::spawn_blocking(move || {
        source_comments::page(
            attachment
                .as_ref()
                .map_or(source.as_path(), |file| file.path()),
            &filter,
            page,
        )
    })
    .await
    .map_err(|_| "无法读取已保存评论。")?
}

#[tauri::command]
async fn export_saved_comments(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    id: String,
    name: String,
    filter: source_comments::Filter,
) -> Result<Option<usize>, String> {
    let task = queue.finished_task(&id)?;
    let title = engine::safe_component(&task.item.title);
    let (source, kind) = tauri::async_runtime::spawn_blocking(move || saved_comments_file(&task, &name))
        .await
        .map_err(|_| "无法定位评论资料。")??;
    let Some(path) = choose_csv_path(
        &app,
        &window,
        "导出已保存评论",
        format!("{title} - 评论.csv"),
    )
    .await?
    else {
        return Ok(None);
    };
    let attachment = saved_comments_attachment(queue.inner(), &source, kind).await?;
    tauri::async_runtime::spawn_blocking(move || {
        source_comments::export(
            attachment
                .as_ref()
                .map_or(source.as_path(), |file| file.path()),
            &path,
            &filter,
        )
    })
    .await
    .map_err(|_| "无法导出已保存评论。")?
    .map(Some)
}

async fn choose_csv_path(
    app: &AppHandle,
    window: &WebviewWindow,
    title: &str,
    name: String,
) -> Result<Option<std::path::PathBuf>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .set_file_name(name)
        .add_filter("CSV 表格", &["csv"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开 CSV 保存对话框。")? else {
        return Ok(None);
    };
    let mut path = path.into_path().map_err(|_| "请选择本机目录保存 CSV。")?;
    if path.extension().is_none() {
        path.set_extension("csv");
    }
    Ok(Some(path))
}

fn replay_chat_file(task: &model::Task, name: &str) -> Result<std::path::PathBuf, String> {
    let (path, kind) = output_inventory::review_file(task, name)?;
    if kind != output_inventory::ReviewKind::ReplayChat {
        return Err("请选择成品清单中的回放聊天文件。".into());
    }
    Ok(path)
}

#[tauri::command]
async fn read_replay_chat(
    queue: State<'_, Queue>,
    id: String,
    name: String,
    filter: replay_chat_archive::Filter,
    cursor: Option<replay_chat_archive::Cursor>,
) -> Result<replay_chat_archive::Page, String> {
    let task = queue.finished_task(&id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let source = replay_chat_file(&task, &name)?;
        replay_chat_archive::page(&source, &filter, cursor)
    })
    .await
    .map_err(|_| "无法读取回放聊天。")?
}

#[tauri::command]
async fn export_replay_chat(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    id: String,
    name: String,
    filter: replay_chat_archive::Filter,
) -> Result<Option<usize>, String> {
    let task = queue.finished_task(&id)?;
    let title = engine::safe_component(&task.item.title);
    let source = tauri::async_runtime::spawn_blocking(move || replay_chat_file(&task, &name))
        .await
        .map_err(|_| "无法定位回放聊天。")??;
    let Some(path) = choose_csv_path(
        &app,
        &window,
        "导出回放聊天",
        format!("{title} - 回放聊天.csv"),
    )
    .await?
    else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || {
        replay_chat_archive::export(&source, &path, &filter)
    })
    .await
    .map_err(|_| "无法导出回放聊天。")?
    .map(Some)
}

#[derive(serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PlaybackOutcome {
    Opened,
    ChooseFile,
    Compatibility {
        name: String,
        recommendation: editing_video::PlaybackRecommendation,
    },
}

#[tauri::command]
async fn open_task_media(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
    name: String,
    original: Option<bool>,
) -> Result<PlaybackOutcome, String> {
    let task = queue.finished_task(&id)?;
    let subtitle_mkv = output_inventory::is_transcribed_mkv(&task, &name);
    let selected = name.clone();
    let (path, kind) = tauri::async_runtime::spawn_blocking(move || {
        output_inventory::review_file(&task, &selected)
    })
    .await
    .map_err(|_| "无法读取成品，请刷新清单")??;
    if kind != output_inventory::ReviewKind::Media {
        return Err("请选择成品清单中的音频或视频。".into());
    }
    if original.unwrap_or_default() {
        open_media_path(&app, &path)?;
        return Ok(PlaybackOutcome::Opened);
    }
    open_with_playback_check(&app, &queue, name, &path, subtitle_mkv).await
}

#[tauri::command]
async fn play_completed_task(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
) -> Result<PlaybackOutcome, String> {
    let task = queue.finished_task(&id)?;
    let selection =
        tauri::async_runtime::spawn_blocking(move || output_inventory::playback_selection(&task))
            .await
            .map_err(|_| "无法读取成品，请刷新清单")??;
    let Some((name, path)) = selection else {
        return Ok(PlaybackOutcome::ChooseFile);
    };
    open_with_playback_check(&app, &queue, name, &path, false).await
}

async fn open_with_playback_check(
    app: &AppHandle,
    queue: &Queue,
    name: String,
    path: &Path,
    subtitle_mkv: bool,
) -> Result<PlaybackOutcome, String> {
    let tools = queue.tools.refreshed();
    if let Some(ffprobe) = tools.ffprobe_path() {
        if let Some(recommendation) =
            editing_video::playback_recommendation(path, ffprobe, subtitle_mkv).await
        {
            return Ok(PlaybackOutcome::Compatibility {
                name,
                recommendation,
            });
        }
    }
    open_media_path(app, path)?;
    Ok(PlaybackOutcome::Opened)
}

fn open_media_path(app: &AppHandle, path: &Path) -> Result<(), String> {
    app.opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .map_err(|_| "无法用系统默认播放器打开。可先定位到文件再选择播放器。".into())
}

#[tauri::command]
async fn export_history(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    format: ExportFormat,
    task_ids: Option<Vec<String>>,
) -> Result<Option<usize>, String> {
    let tasks = finished_tasks(queue.snapshot().tasks, task_ids.as_deref());
    if tasks.is_empty() {
        return Err("没有可导出的历史记录".into());
    }

    let extension = format.extension();
    let Some(path) = pick_report_destination(
        &app,
        &window,
        "导出下载历史",
        &format!("QuickDownload-history.{extension}"),
        extension,
    )
    .await?
    else {
        return Ok(None);
    };
    tauri::async_runtime::spawn_blocking(move || write_export(&path, format, &tasks))
        .await
        .map_err(|error| format!("导出历史记录失败。{error}"))?
        .map(Some)
}

#[tauri::command]
async fn export_batch_result(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    id: String,
    task_ids: Option<Vec<String>>,
) -> Result<Option<usize>, String> {
    let selected_snapshot = task_ids.as_ref().map(|_| queue.snapshot());
    let Some(path) = pick_report_destination(
        &app,
        &window,
        "保存批次结果",
        if task_ids.is_some() {
            "QuickDownload-批次筛选结果.csv"
        } else {
            "QuickDownload-批次结果.csv"
        },
        "csv",
    )
    .await?
    else {
        return Ok(None);
    };
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = selected_snapshot.unwrap_or_else(|| queue.snapshot());
        batch_result::export(&snapshot, &id, task_ids.as_deref(), &path)
    })
    .await
    .map_err(|_| "导出批次结果中断。")?
    .map(Some)
}

async fn pick_report_destination(
    app: &AppHandle,
    window: &WebviewWindow,
    title: &str,
    name: &str,
    extension: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(window)
        .set_title(title)
        .set_file_name(name)
        .add_filter(extension.to_ascii_uppercase(), &[extension])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    receive
        .await
        .map_err(|_| "无法打开保存对话框。")?
        .map(|path| {
            path.into_path()
                .map_err(|_| "请选择本地文件作为导出位置。".into())
        })
        .transpose()
}

#[tauri::command]
async fn export_task_file(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    task_ids: Vec<String>,
) -> Result<Option<usize>, String> {
    if !(1..=task_file::MAX_TASKS).contains(&task_ids.len()) {
        return Err(format!(
            "每个文件可导出 1 到 {} 项任务",
            task_file::MAX_TASKS
        ));
    }
    let snapshot = queue.snapshot();
    let mut available: std::collections::HashMap<_, _> = snapshot
        .tasks
        .iter()
        .filter(|task| task.batch_merge.is_none())
        .map(|task| (task.id.as_str(), task))
        .collect();
    let recipes = task_ids
        .iter()
        .map(|id| {
            available
                .remove(id.as_str())
                .map(task_file::TaskRecipe::from)
                .ok_or("所选任务已移除或属于合并任务，请重新选择")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let content = task_file::encode(recipes)?;
    save_transfer_file(
        app,
        window,
        "导出下载任务",
        "QuickDownload-tasks.json",
        task_file::PlanFormat::Json,
        content,
    )
    .await
    .map(|saved| saved.then_some(task_ids.len()))
}

#[tauri::command]
async fn export_download_plan(
    app: AppHandle,
    window: WebviewWindow,
    request: task_file::PlanExport,
) -> Result<Option<usize>, String> {
    let format = request.format;
    let (count, content) = tauri::async_runtime::spawn_blocking(move || request.encode())
        .await
        .map_err(|_| "生成下载计划文件中断")??;
    let (title, file_name) = match format {
        task_file::PlanFormat::Json => ("保存下载计划", "QuickDownload-plan.json"),
        task_file::PlanFormat::Csv => ("导出选集清单", "QuickDownload-selection.csv"),
    };
    save_transfer_file(app, window, title, file_name, format, content)
        .await
        .map(|saved| saved.then_some(count))
}

#[tauri::command]
async fn export_download_plan_review(
    app: AppHandle,
    window: WebviewWindow,
    request: plan_review::ReviewExport,
) -> Result<Option<usize>, String> {
    let (count, content) = tauri::async_runtime::spawn_blocking(move || request.encode())
        .await
        .map_err(|_| "生成下载计划核对报告中断")??;
    save_transfer_file(
        app,
        window,
        "导出下载计划核对报告",
        "QuickDownload-plan-review.csv",
        task_file::PlanFormat::Csv,
        content,
    )
    .await
    .map(|saved| saved.then_some(count))
}

#[tauri::command]
async fn export_playlist_catalog(
    app: AppHandle,
    window: WebviewWindow,
    request: playlist_catalog::Export,
) -> Result<Option<usize>, String> {
    let format = request.format;
    let (name, count, content) = tauri::async_runtime::spawn_blocking(move || request.encode())
        .await
        .map_err(|_| "生成作品清单中断")??;
    save_transfer_file(app, window, "导出作品清单", &name, format, content)
        .await
        .map(|saved| saved.then_some(count))
}

async fn save_transfer_file(
    app: AppHandle,
    window: WebviewWindow,
    title: &'static str,
    file_name: &str,
    format: task_file::PlanFormat,
    content: Vec<u8>,
) -> Result<bool, String> {
    let (kind, extension) = match format {
        task_file::PlanFormat::Json => ("JSON", "json"),
        task_file::PlanFormat::Csv => ("CSV", "csv"),
    };
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title(title)
        .set_file_name(file_name)
        .add_filter(kind, &[extension])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开保存对话框")? else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|_| "请选择本地文件")?;
    tauri::async_runtime::spawn_blocking(move || match format {
        task_file::PlanFormat::Json => portable_file::write_json(&path, &content, title),
        task_file::PlanFormat::Csv => portable_file::write_csv(&path, &content, title),
    })
    .await
    .map_err(|_| "保存文件中断")??;
    Ok(true)
}

#[tauri::command]
async fn import_task_file(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<Option<task_file::TaskImport>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("打开 QuickDownload 任务文件")
        .add_filter("JSON", &["json"])
        .pick_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开任务文件选择器")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本地任务文件")?;
    tauri::async_runtime::spawn_blocking(move || task_file::read_import(&path))
        .await
        .map_err(|_| "读取任务文件中断")?
        .map(Some)
}

#[tauri::command]
async fn preview_task_file(
    queue: State<'_, Queue>,
    tasks: Vec<task_file::TaskRecipe>,
) -> Result<queue::TaskFilePreview, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.preview_task_file(tasks))
        .await
        .map_err(|_| "核对任务文件中断")?
}

#[tauri::command]
async fn add_task_file(
    queue: State<'_, Queue>,
    tasks: Vec<task_file::TaskRecipe>,
) -> Result<queue::TaskFileResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.add_task_file(tasks))
        .await
        .map_err(|_| "加入文件中的任务时中断")?
}

#[tauri::command]
fn download_archive_info(queue: State<'_, Queue>) -> Result<archive::ArchiveInfo, String> {
    queue.archive_info()
}

#[tauri::command]
fn set_archive_skipping(
    queue: State<'_, Queue>,
    enabled: bool,
) -> Result<archive::ArchiveInfo, String> {
    queue.set_archive_skipping(enabled)
}

#[tauri::command]
async fn import_download_archive(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
) -> Result<Option<archive::ImportReport>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导入 yt-dlp 下载归档")
        .pick_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开归档对话框")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本机归档文件")?;
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || queue.import_archive(&path))
        .await
        .map_err(|error| format!("导入下载归档失败。{error}"))?
        .map(Some)
}

#[tauri::command]
async fn export_download_archive(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
) -> Result<Option<usize>, String> {
    let entries = queue.archive_entries()?;
    if entries.is_empty() {
        return Err("还没有可导出的下载归档条目".into());
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导出 yt-dlp 下载归档")
        .set_file_name("QuickDownload-archive.txt")
        .add_filter("yt-dlp 归档", &["txt"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开归档对话框")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本机归档文件")?;
    tauri::async_runtime::spawn_blocking(move || {
        archive::write_export(&path, &entries)?;
        Ok(Some(entries.len()))
    })
    .await
    .map_err(|error| format!("导出下载归档失败。{error}"))?
}

#[derive(serde::Serialize)]
struct PreparedBrowserExtension {
    folder: String,
    browsers: Vec<browser_launch::Browser>,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    backup: Option<String>,
}

#[tauri::command]
async fn prepare_browser_extension(
    app: AppHandle,
    queue: State<'_, Queue>,
    open_folder: bool,
) -> Result<PreparedBrowserExtension, String> {
    let data = queue.tools.data_dir().to_path_buf();
    let (directory, browsers) = tauri::async_runtime::spawn_blocking(move || {
        let directory = browser_extension::prepare(&data)?;
        Ok::<_, String>((directory, browser_launch::installed()))
    })
    .await
    .map_err(|_| "准备浏览器扩展时中断。")??;
    if open_folder {
        app.opener()
            .open_path(directory.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|error| format!("无法打开扩展文件夹。{error}"))?;
    }
    Ok(PreparedBrowserExtension {
        folder: directory.to_string_lossy().into_owned(),
        browsers,
        version: browser_extension::version()?,
        backup: None,
    })
}

#[tauri::command]
async fn update_browser_extension(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
) -> Result<Option<PreparedBrowserExtension>, String> {
    let extensions = queue.tools.data_dir().join("browser-extensions");
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut picker = app.dialog().file().set_parent(&window)
        .set_title("选择浏览器已加载的 QuickDownload 扩展文件夹");
    if extensions.is_dir() {
        picker = picker.set_directory(extensions);
    }
    picker.pick_folder(move |path| { let _ = send.send(path); });
    let Some(path) = receive.await.map_err(|_| "无法打开扩展文件夹选择窗口")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本机扩展文件夹")?;
    tauri::async_runtime::spawn_blocking(move || {
        let version = browser_extension::version()?;
        let update = browser_extension::update(&path)?;
        Ok(Some(PreparedBrowserExtension {
            folder: update.folder.to_string_lossy().into_owned(),
            browsers: browser_launch::installed(),
            version,
            backup: update.backup.map(|path| path.to_string_lossy().into_owned()),
        }))
    })
    .await
    .map_err(|_| "浏览器扩展更新中断。")?
}

#[tauri::command]
async fn open_browser_extension_guide(browser: browser_launch::Browser) -> Result<(), String> {
    browser_launch::open_extension_guide(browser)
}

#[tauri::command]
async fn export_browser_extension(app: AppHandle, window: WebviewWindow) -> Result<bool, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导出 QuickDownload 浏览器扩展")
        .set_file_name(browser_extension::ARCHIVE_NAME)
        .add_filter("ZIP", &["zip"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开扩展导出对话框")? else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|_| "请选择本机文件")?;
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = browser_extension::archive()?;
        portable_file::write_zip(&path, &bytes, "浏览器扩展")?;
        Ok(true)
    })
    .await
    .map_err(|_| "导出浏览器扩展时中断")?
}

#[tauri::command]
fn open_download_folder(app: AppHandle, queue: State<'_, Queue>) -> Result<(), String> {
    let destination = queue.snapshot().settings.destination;
    output_folders::create_destination(Path::new(&destination))
        .map_err(|error| format!("无法创建保存目录。{error}"))?;
    app.opener()
        .open_path(destination, None::<&str>)
        .map_err(|error| format!("无法打开保存位置。{error}"))
}

#[tauri::command]
fn resolve_login_site(url: String) -> Result<String, String> {
    connection::login_site(&url).ok_or_else(|| "请填写有效的网站域名或 HTTP / HTTPS 链接".into())
}

#[tauri::command]
fn resolve_login_sites(urls: Vec<String>) -> Result<Vec<Option<String>>, String> {
    if urls.len() > engine::INPUT_LIMIT {
        return Err("同站链接核对数量超出解析范围。".into());
    }
    Ok(urls.iter().map(|url| connection::login_site(url)).collect())
}

#[tauri::command]
async fn open_source_page(
    app: AppHandle,
    url: String,
    browser: Option<browser_launch::Browser>,
) -> Result<(), String> {
    let url = model::web_url(&url).ok_or("媒体链接无效")?;
    if let Some(browser) = browser {
        return browser_launch::open(browser, url.as_str());
    }
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|_| "无法在浏览器打开此链接。".into())
}

#[tauri::command]
fn list_subscriptions(queue: State<'_, Queue>) -> Vec<SubscriptionView> {
    queue.subscriptions()
}

#[tauri::command]
fn add_subscription(queue: State<'_, Queue>, input: NewSubscription) -> Result<(), String> {
    let id = queue.add_subscription(input)?;
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = queue.check_subscription(id).await {
            eprintln!("{error}");
        }
    });
    Ok(())
}

#[tauri::command]
async fn export_subscription_file(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
    ids: Vec<String>,
    include_checked: bool,
) -> Result<Option<usize>, String> {
    if !(1..=subscriptions::MAX_SUBSCRIPTIONS).contains(&ids.len()) {
        return Err("请选择要导出的订阅来源".into());
    }
    let count = ids.len();
    let queue = queue.inner().clone();
    let bytes = tauri::async_runtime::spawn_blocking(move || {
        let snapshot = queue.snapshot();
        let mut sources: std::collections::HashMap<_, _> = snapshot
            .subscriptions
            .iter()
            .map(|item| (item.id.as_str(), item))
            .collect();
        let selected = ids
            .iter()
            .map(|id| {
                sources
                    .remove(id.as_str())
                    .ok_or("所选订阅已移除，请重新选择")
            })
            .collect::<Result<Vec<_>, _>>()?;
        subscription_file::encode(&selected, include_checked)
    })
    .await
    .map_err(|_| "生成订阅文件中断")??;
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("导出来源订阅")
        .set_file_name("QuickDownload-subscriptions.json")
        .add_filter("JSON", &["json"])
        .save_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开订阅保存对话框")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本地订阅文件")?;
    tauri::async_runtime::spawn_blocking(move || {
        portable_file::write_json(&path, &bytes, "订阅文件")
    })
    .await
    .map_err(|_| "导出订阅文件中断")??;
    Ok(Some(count))
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionFileDraft {
    file_name: String,
    token: String,
    #[serde(flatten)]
    preview: queue::SubscriptionFilePreview,
}

#[tauri::command]
async fn import_subscription_file(
    app: AppHandle,
    window: WebviewWindow,
    queue: State<'_, Queue>,
) -> Result<Option<SubscriptionFileDraft>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_parent(&window)
        .set_title("打开 QuickDownload 订阅文件")
        .add_filter("JSON", &["json"])
        .pick_file(move |path| {
            let _ = send.send(path);
        });
    let Some(path) = receive.await.map_err(|_| "无法打开订阅文件选择器")? else {
        return Ok(None);
    };
    let path = path.into_path().map_err(|_| "请选择本地订阅文件")?;
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let (file_name, sources) = subscription_file::read_import(&path)?;
        let preview = queue.preview_subscription_file(&sources);
        let token = app
            .state::<subscription_file::StagedImport>()
            .replace(sources);
        Ok(Some(SubscriptionFileDraft {
            file_name,
            token,
            preview,
        }))
    })
    .await
    .map_err(|_| "读取订阅文件中断")?
}

#[tauri::command]
async fn add_subscription_file(
    app: AppHandle,
    queue: State<'_, Queue>,
    token: String,
    positions: Vec<usize>,
) -> Result<queue::SubscriptionFileResult, String> {
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<subscription_file::StagedImport>()
            .confirm(&token, &positions, |selected| {
                queue.add_subscription_file(selected)
            })
    })
    .await
    .map_err(|_| "导入订阅时中断")?
}

#[tauri::command]
fn subscription_action(queue: State<'_, Queue>, id: String, action: String) -> Result<(), String> {
    queue.subscription_action(&id, &action)
}

#[tauri::command]
fn update_subscription_rules(
    queue: State<'_, Queue>,
    id: String,
    rules: SubscriptionRules,
    recheck_existing: bool,
) -> Result<(), String> {
    queue.update_subscription_rules(&id, rules, recheck_existing)
}

#[tauri::command]
fn update_subscription_audio_preference(
    queue: State<'_, Queue>,
    id: String,
    audio_preference: Option<model::audio_preference::AudioPreference>,
) -> Result<(), String> {
    queue.update_subscription_audio_preference(&id, audio_preference.unwrap_or_default())
}

#[tauri::command]
fn update_subscription_subtitles(
    queue: State<'_, Queue>,
    id: String,
    settings: subscriptions::subtitles::Settings,
) -> Result<(), String> {
    queue.update_subscription_subtitles(&id, settings)
}

#[tauri::command]
fn update_subscription_destination(
    queue: State<'_, Queue>,
    id: String,
    destination: subscriptions::destination::Destination,
) -> Result<(), String> {
    queue.update_subscription_destination(&id, destination)
}

#[tauri::command]
async fn open_subscription_folder(
    app: AppHandle,
    queue: State<'_, Queue>,
    id: String,
) -> Result<(), String> {
    let queue = queue.inner().clone();
    let folder = tauri::async_runtime::spawn_blocking(move || queue.subscription_folder(&id))
        .await
        .map_err(|_| "打开订阅保存位置时中断")??;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|error| format!("无法打开订阅保存位置。{error}"))
}

#[tauri::command]
async fn list_subscription_runs(
    queue: State<'_, Queue>,
    id: String,
) -> Result<Vec<queue::SubscriptionRun>, String> {
    queue.subscription_runs(&id)
}

#[tauri::command]
async fn read_subscription_run(
    queue: State<'_, Queue>,
    id: String,
    run_id: i64,
) -> Result<Vec<queue::SubscriptionDecisionRow>, String> {
    queue.subscription_run_rows(&id, run_id)
}

#[tauri::command]
async fn preview_subscription(
    queue: State<'_, Queue>,
    request: queue::SubscriptionPreviewRequest,
) -> Result<queue::SubscriptionPreview, queue::SiteRequestError> {
    queue.preview_subscription(request).await
}

#[tauri::command]
async fn check_subscription(
    queue: State<'_, Queue>,
    id: String,
    force_full: Option<bool>,
) -> Result<(), String> {
    queue
        .check_subscription_with_mode(id, force_full.unwrap_or(false))
        .await
}

fn start_subscription_scheduler(queue: Queue) {
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(45));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            for id in queue.due_subscriptions() {
                let queue = queue.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = queue.check_subscription(id).await {
                        eprintln!("{error}");
                    }
                });
            }
        }
    });
}

fn main() {
    if let Some(code) = live_recording::run_proxy() {
        std::process::exit(code);
    }
    let application = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_override = std::env::var_os("QUICKDOWNLOAD_DATA_DIR")
                .map(std::path::PathBuf::from)
                .filter(|directory| directory.is_absolute());
            let app_data = match &data_override {
                Some(directory) => directory.clone(),
                None => app.path().app_local_data_dir()?,
            };
            std::fs::create_dir_all(&app_data)?;
            app.manage(external_links::Inbox::open(
                &app_data.join("external-links.sqlite3"),
            )?);
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                if let Err(error) = handle
                    .state::<external_links::Inbox>()
                    .receive(event.urls())
                {
                    eprintln!("{error}");
                }
                if let Some(window) = handle.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            });
            if let Some(urls) = app.deep_link().get_current()? {
                if let Err(error) = app.state::<external_links::Inbox>().receive(urls) {
                    eprintln!("{error}");
                }
            }
            let destination = if data_override.is_some() {
                app_data.join("Downloads")
            } else {
                app.path()
                    .download_dir()
                    .unwrap_or_else(|_| app_data.clone())
                    .join("QuickDownload")
            };
            let resources = app.path().resource_dir()?;
            let tools = Tools::discover(&resources, app_data.join("engine-cache"));
            let settings = Settings {
                destination: destination.to_string_lossy().into_owned(),
                concurrency: 2,
                connection: connection::Connection::default(),
                transcription: transcription::TranscriptionSettings::default(),
                folder_by: model::FolderBy::Flat,
            };
            let queue = Queue::open(&app_data.join("queue.sqlite3"), settings, tools)?;
            let transcription_installer =
                transcription_setup::Installer::new(&app_data, &resources);
            if let Err(error) = transcription_installer.restore_bundled_settings(&queue) {
                eprintln!("无法恢复内置转写程序设置。{error}");
            }
            app.manage(queue.clone());
            app.manage(transcription_installer);
            let key_store = subtitle_translation::KeyStore::new(&app_data);
            app.manage(key_store.clone());
            app.manage(EngineUpdater::new(&app_data));
            let history_jobs = merge_history_command::HistoryJobs::default();
            app.manage(history_jobs.clone());
            app.manage(history_relink::Pending::default());
            app.manage(subscription_file::StagedImport::default());
            app.manage(batch_import::WorkbookImports::default());
            task_notifications::start(app.handle().clone(), queue.clone());
            queue.kick();
            automatic_transcription::start(queue.clone(), history_jobs, key_store);
            start_subscription_scheduler(queue);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            get_external_links,
            dismiss_external_links,
            store_external_link_batch,
            import_external_links,
            export_external_links,
            task_diagnostics,
            get_tools,
            check_wechat_channels_service,
            test_wechat_channels_share,
            set_aria2_path,
            install_aria2,
            engine_reference,
            engine_extractor_catalog,
            engine_cache_usage,
            clear_engine_cache,
            video_password_status,
            set_video_password,
            match_engine_extractor,
            import_batch_links,
            import_source_info_links,
            inspect_batch_workbook,
            close_batch_workbook,
            import_download_presets,
            export_download_presets,
            engine_update::engine_update_info,
            engine_update::check_engine_update,
            app_release::check_app_release,
            engine_update::install_engine_update,
            engine_update::restore_engine,
            analyze_links,
            batch_media_details,
            hls_sections,
            preview_source_cover,
            refresh_source_cover_urls,
            list_source_covers,
            preview_source_subtitle,
            analyze_playlist_page,
            analyze_playlist_selection,
            restore_saved_playlist,
            search_media,
            read_download_draft,
            store_download_draft,
            list_parked_download_drafts,
            remove_parked_download_drafts,
            switch_download_draft,
            enqueue,
            enqueue_attachment_recovery,
            preview_enqueue,
            check_library_matches,
            output_folders::storage::check_download_destination,
            simulate_download_plan,
            task_action,
            restart_task_from_start,
            apply_queue_selection,
            reschedule_task,
            retry_failed,
            preview_guided_retries,
            apply_guided_retries,
            retry_with_options,
            set_queue_paused,
            set_prevent_idle_sleep,
            set_task_notifications,
            task_notifications::test_task_notification,
            resume_download_batch,
            save_settings,
            save_website_setting,
            website_retry_tasks,
            transcription_setup::transcription_setup,
            transcription_setup::apply_transcription_settings,
            transcription_setup::install_transcription_model,
            transcription_setup::cancel_transcription_model,
            reveal_task,
            task_outputs,
            task_attachment_recovery_status,
            history_relink::preview_history_relink,
            history_relink::confirm_history_relink,
            reveal_task_file,
            open_task_cover,
            review_task_output,
            preview_embedded_source,
            export_embedded_source,
            preview_embedded_subtitle,
            read_saved_comments,
            export_saved_comments,
            read_replay_chat,
            export_replay_chat,
            chapter_export::export_chapter_timeline,
            open_task_media,
            play_completed_task,
            export_history,
            export_batch_result,
            export_task_file,
            export_download_plan,
            export_download_plan_review,
            export_playlist_catalog,
            import_task_file,
            preview_task_file,
            add_task_file,
            merge_history_command::merge_history,
            merge_history_command::cancel_history_operation,
            merge_history_command::reveal_history_video,
            merge_history_command::pick_history_subtitle_files,
            merge_history_command::attach_history_subtitles,
            merge_history_command::save_transcription_subtitle_video,
            merge_history_command::convert_history_video,
            merge_history_command::export_history_tags,
            merge_history_command::export_batch_media_tags,
            merge_history_command::prepare_batch_media_tags,
            merge_history_command::pick_batch_tag_media,
            merge_history_command::export_history_clips,
            merge_history_command::preview_history_frame,
            merge_history_command::export_history_frames,
            merge_history_command::prepare_history_delivery,
            merge_history_command::prepare_history_playlist,
            merge_history_command::export_history_playlist,
            merge_history_command::export_history_delivery,
            merge_history_command::verify_history_delivery,
            merge_history_command::preview_pending_move,
            merge_history_command::move_pending_tasks,
            queue::pending_preset::preview_pending_preset,
            queue::pending_preset::apply_pending_preset,
            merge_history_command::open_history_frame,
            merge_history_command::prepare_history_video_batch,
            merge_history_command::convert_history_video_batch,
            merge_history_command::open_history_video,
            merge_history_command::export_history_tracks,
            merge_history_command::prepare_history_transcription,
            merge_history_command::pick_transcription_media,
            merge_history_command::transcription_audio_tracks,
            merge_history_command::pick_audio_batch_media,
            merge_history_command::export_audio_batch,
            merge_history_command::export_track_batch,
            merge_history_command::transcribe_history_batch,
            merge_history_command::list_manual_transcription_jobs,
            merge_history_command::resume_manual_transcription_job,
            merge_history_command::reveal_manual_transcription_file,
            merge_history_command::replace_local_manual_transcription_source,
            merge_history_command::remove_manual_transcription_job,
            automatic_transcription::cancel_automatic_transcription,
            automatic_transcription::set_queued_transcription,
            automatic_transcription::resume_automatic_transcription,
            subtitle_translation::deepseek_translation_status,
            subtitle_translation::check_deepseek_translation_connection,
            subtitle_translation::save_deepseek_translation_key,
            merge_history_command::prepare_history_subtitles,
            merge_history_command::translate_history_subtitles,
            merge_history_command::reveal_history_track_export,
            download_archive_info,
            set_archive_skipping,
            import_download_archive,
            export_download_archive,
            export_browser_extension,
            prepare_browser_extension,
            update_browser_extension,
            open_browser_extension_guide,
            open_download_folder,
            resolve_login_site,
            resolve_login_sites,
            open_source_page,
            list_subscriptions,
            add_subscription,
            export_subscription_file,
            import_subscription_file,
            add_subscription_file,
            subscription_action,
            update_subscription_rules,
            update_subscription_audio_preference,
            update_subscription_subtitles,
            update_subscription_destination,
            open_subscription_folder,
            list_subscription_runs,
            read_subscription_run,
            preview_subscription,
            check_subscription
        ])
        .build(tauri::generate_context!())
        .expect("cannot start QuickDownload");
    application.run(|app, event| {
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            let queue = app.state::<Queue>().inner().clone();
            let history_jobs = app
                .state::<merge_history_command::HistoryJobs>()
                .inner()
                .clone();
            let history_wait = history_jobs
                .begin_shutdown()
                .then_some(Duration::from_secs(3));
            if let Some(wait) = queue.begin_shutdown().max(history_wait) {
                if code.is_none() || !wait.is_zero() {
                    api.prevent_exit();
                }
                if wait.is_zero() {
                    return;
                }
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = tokio::time::timeout(wait, async {
                        while queue.has_workers() || history_jobs.running() {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    })
                    .await;
                    app.exit(0);
                });
            }
        }
    });
}
