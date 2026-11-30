use crate::{
    engine::select_output,
    model::{DownloadOptions, MissingAttachment, MissingSubtitleTrack, Mode, Status, Task},
};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashSet,
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Csv,
    Json,
}

impl ExportFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

pub fn finished_tasks(tasks: Vec<Task>, task_ids: Option<&[String]>) -> Vec<Task> {
    let ids = task_ids.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    let mut finished: Vec<_> = tasks
        .into_iter()
        .rev()
        .filter(|task| {
            task.status == Status::Done
                && ids
                    .as_ref()
                    .is_none_or(|ids| ids.contains(task.id.as_str()))
        })
        .collect();
    finished.sort_by_key(|task| Reverse(task.completed_at));
    finished
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum OutputState {
    Present,
    Missing,
    Unavailable,
}

impl OutputState {
    fn label(self) -> &'static str {
        match self {
            Self::Present => "存在",
            Self::Missing => "缺失",
            Self::Unavailable => "无法访问",
        }
    }
}

fn output_state(task: &Task) -> OutputState {
    if task.relocated_directory.is_some() {
        return if crate::output_inventory::needs_relink(task) {
            OutputState::Missing
        } else {
            OutputState::Present
        };
    }
    let Some(path) = task.output_path.as_deref().map(Path::new) else {
        return OutputState::Missing;
    };
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => OutputState::Present,
        Ok(metadata) if metadata.is_dir() => {
            if fs::read_dir(path).is_err() {
                OutputState::Unavailable
            } else if select_output(task, path).is_ok() {
                OutputState::Present
            } else {
                OutputState::Missing
            }
        }
        Ok(_) => OutputState::Missing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => OutputState::Missing,
        Err(_) => OutputState::Unavailable,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRecord<'a> {
    id: &'a str,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    author: Option<&'a str>,
    source: &'a str,
    url: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    playlist_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_on: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recording_seconds: Option<f64>,
    output_path: Option<&'a str>,
    output_state: OutputState,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skipped_fragments: bool,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    missing_attachments: &'a [MissingAttachment],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    missing_subtitle_tracks: &'a [MissingSubtitleTrack],
    recipe: &'a DownloadOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_merge: Option<&'a crate::model::BatchMerge>,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    subscription_origins: &'a [crate::model::SubscriptionOrigin],
}

impl<'a> From<&'a Task> for HistoryRecord<'a> {
    fn from(task: &'a Task) -> Self {
        Self {
            id: &task.id,
            title: &task.item.title,
            author: task.item.author.as_deref(),
            source: &task.item.source,
            url: &task.item.url,
            playlist_index: task.item.playlist_index,
            published_on: task.item.published_on.as_deref(),
            completed_at: task.completed_at,
            duration_seconds: task.item.duration,
            recording_seconds: task.recording_seconds,
            output_path: task.output_path.as_deref(),
            output_state: output_state(task),
            skipped_fragments: task.skipped_fragments,
            missing_attachments: &task.missing_attachments,
            missing_subtitle_tracks: &task.missing_subtitle_tracks,
            recipe: &task.options,
            batch_merge: task.batch_merge.as_ref(),
            subscription_origins: &task.subscription_origins,
        }
    }
}

pub(crate) const FRAGMENT_WARNING_COLUMN: &str = "分片下载提示";
pub(crate) const FRAGMENT_WARNING_TEXT: &str = "已跳过缺失分片";
pub(crate) const MISSING_ATTACHMENT_COLUMN: &str = "保存时缺少";

pub(crate) fn fragment_warning(skipped: bool) -> &'static str {
    if skipped { FRAGMENT_WARNING_TEXT } else { "" }
}

pub(crate) fn attachment_warning(
    attachments: &[MissingAttachment],
    tracks: &[MissingSubtitleTrack],
) -> String {
    attachments
        .iter()
        .map(|attachment| {
            let languages = tracks.iter()
                .filter(|track| *attachment == MissingAttachment::Subtitle
                    || (*attachment == MissingAttachment::EmbeddedSubtitles && !track.file_only))
                .map(|track| track.id.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            if languages.is_empty() {
                attachment.label().to_owned()
            } else {
                format!("{}（{}）", attachment.label(), languages.into_iter().collect::<Vec<_>>().join("、"))
            }
        })
        .collect::<Vec<_>>()
        .join("、")
}

pub(crate) fn csv_row(output: &mut impl Write, fields: &[&str]) -> io::Result<()> {
    for (index, value) in fields.iter().enumerate() {
        if index > 0 {
            output.write_all(b",")?;
        }
        let first = value
            .trim_start_matches(|character: char| {
                character.is_whitespace() || character == '\u{feff}'
            })
            .chars()
            .next();
        let dangerous = value.chars().next().is_some_and(char::is_control)
            || matches!(
                first,
                Some('=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠' | '−')
            );
        let prefix = if dangerous { "'" } else { "" };
        write!(output, "\"{prefix}{}\"", value.replace('"', "\"\""))?;
    }
    output.write_all(b"\r\n")
}

fn write_csv(mut output: impl Write, records: &[HistoryRecord<'_>]) -> io::Result<()> {
    output.write_all(b"\xef\xbb\xbf")?;
    csv_row(
        &mut output,
        &[
            "标题",
            "作者",
            "来源",
            "来源链接",
            "播放列表序号",
            "发布日期",
            "完成时间（Unix 秒，UTC）",
            "媒体时长（秒）",
            "录制时长（秒）",
            "下载类型",
            "成品路径",
            "文件状态",
            "下载设置（JSON）",
            "来源订阅",
            FRAGMENT_WARNING_COLUMN,
            MISSING_ATTACHMENT_COLUMN,
        ],
    )?;
    for record in records {
        let mode = match (record.batch_merge.is_some(), record.recipe.mode) {
            (true, _) => "合并视频",
            (false, Mode::Video) => "视频",
            (false, Mode::Audio) => "音频",
            (false, Mode::Subs) => "字幕",
            (false, Mode::Cover) => "封面",
            (false, Mode::Pack) => "素材包",
            (false, Mode::Chat) => "回放聊天",
        };
        let subscriptions = record
            .subscription_origins
            .iter()
            .map(|origin| origin.name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        csv_row(
            &mut output,
            &[
                record.title,
                record.author.unwrap_or_default(),
                record.source,
                record.url,
                &record
                    .playlist_index
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
                record.published_on.unwrap_or_default(),
                &record
                    .completed_at
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
                &record
                    .duration_seconds
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
                &record
                    .recording_seconds
                    .map(|value| value.to_string())
                    .unwrap_or_default(),
                mode,
                record.output_path.unwrap_or_default(),
                record.output_state.label(),
                &serde_json::to_string(record.recipe).map_err(io::Error::other)?,
                &subscriptions,
                fragment_warning(record.skipped_fragments),
                &attachment_warning(record.missing_attachments, record.missing_subtitle_tracks),
            ],
        )?;
    }
    Ok(())
}

pub fn write_export(path: &Path, format: ExportFormat, tasks: &[Task]) -> Result<usize, String> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(format.extension()))
    {
        return Err(format!("请选择使用 .{} 扩展名的文件", format.extension()));
    }
    let directory = path.parent().ok_or("无法确定导出文件夹")?;
    let replace = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => return Err("请选择普通文件作为导出位置".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("无法访问导出位置。{error}")),
    };

    let records: Vec<_> = tasks.iter().map(HistoryRecord::from).collect();
    let mut temporary =
        NamedTempFile::new_in(directory).map_err(|error| format!("无法创建导出文件。{error}"))?;
    {
        let mut output = BufWriter::new(temporary.as_file_mut());
        match format {
            ExportFormat::Csv => write_csv(&mut output, &records),
            ExportFormat::Json => serde_json::to_writer_pretty(&mut output, &records)
                .map_err(io::Error::other)
                .and_then(|()| output.write_all(b"\n")),
        }
        .and_then(|()| output.flush())
        .map_err(|error| format!("无法写入导出文件。{error}"))?;
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| format!("无法保存导出文件。{error}"))?;
    if replace {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    }
    .map_err(|error| format!("无法保存导出文件。{}", error.error))?;
    Ok(records.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::MediaItem, smoke::options};

    fn task(id: &str, status: Status) -> Task {
        Task {
            id: id.into(),
            item: MediaItem {
                url: format!("https://example.com/{id}"),
                title: id.into(),
                source: "媒体来源".into(),
                author: None,
                source_description: None,
                creator: None,
                media_id: None,
                archive_keys: Vec::new(),
                source_index: None,
                playlist_title: None,
                duration: None,
                published_on: None,
                view_count: None,
                like_count: None,
                comment_count: None,
                license: None,
                availability: None,
                thumbnail: None,
                thumbnail_alternatives: Vec::new(),
                heights: Vec::new(),
                source_resolution: None,
                orientation: None,
                subtitles: Vec::new(),
                source_subtitle_match: None,
                is_flat: false,
                replay_chat: None,
                douyin_guest_playback: false,
                formats: Vec::new(),
                chapters: Vec::new(),
                link_times: Vec::new(),
                live_status: None,
                scheduled_live_at: None,
                playlist_index: None,
            },
            options: options(Mode::Video),
            status,
            destination: "/private/default-destination".into(),
            folder_name: None,
            require_existing_destination: false,
            staging_folder: None,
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
            video_audio: Default::default(),
            ignore_archive: false,
            media_files: vec![],
            subtitle_files: vec![],
            subtitle_translations: Default::default(),
            bilingual_subtitle_translations: Default::default(),
            subtitle_translation_tracks: Default::default(),
            transcription_files: vec![],
            transcription_sources: Default::default(),
            automatic_transcription: None,
            automatic_transcription_checkpoints: Default::default(),
            automatic_transcription_progress: None,
            audio_files: vec![],
            size_result: None,
            ignore_size_limits: false,
            batch_merge: None,
            batch_id: None,
            subscription_origins: Vec::new(),
        }
    }

    #[test]
    fn only_finished_tasks_are_exported_in_completion_order() {
        let mut earlier = task("earlier", Status::Done);
        earlier.completed_at = Some(10);
        let mut later = task("later", Status::Done);
        later.completed_at = Some(20);
        let tasks = vec![
            later,
            task("first", Status::Done),
            task("waiting", Status::Waiting),
            task("second", Status::Done),
            task("failed", Status::Failed),
            earlier,
        ];
        let full = finished_tasks(tasks.clone(), None);
        assert_eq!(
            full.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(),
            ["later", "earlier", "second", "first"]
        );
        let ids = ["first", "failed", "first", "nonexistent"].map(str::to_string);
        let matched = finished_tasks(tasks, Some(&ids));
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, "first");
    }

    #[test]
    fn csv_quotes_unicode_delimiters_and_neutralizes_formula_prefixes() {
        let mut output = Vec::new();
        csv_row(
            &mut output,
            &[
                "中文,\"引号\"\n下一行",
                "\t=A1",
                "  \u{feff}＋1",
                "@SUM(A1)",
                "https://example.com/?a=1,b=2",
            ],
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            "\"中文,\"\"引号\"\"\n下一行\",\"'\t=A1\",\"'  \u{feff}＋1\",\"'@SUM(A1)\",\"https://example.com/?a=1,b=2\"\r\n"
        );
    }

    #[test]
    fn export_replaces_a_regular_file_preserves_json_data_and_marks_missing_outputs() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("节目.mp4");
        fs::write(&output, b"media bytes").unwrap();
        let mut video = task("video", Status::Done);
        video.item.title = "＝公式,\"原文\"\n第二行".into();
        video.item.author = Some("创作者".into());
        video.item.published_on = Some("2026-11-20".into());
        video.item.playlist_index = Some(4);
        video.item.duration = Some(12.25);
        video.completed_at = Some(1_795_175_260);
        video.output_path = Some(output.to_string_lossy().into_owned());
        video.skipped_fragments = true;
        video.missing_attachments = vec![MissingAttachment::Cover];
        video
            .subscription_origins
            .push(crate::model::SubscriptionOrigin {
                id: "source-1".into(),
                name: "=访谈合集".into(),
            });

        let empty_bundle = directory.path().join("空素材包");
        fs::create_dir(&empty_bundle).unwrap();
        let mut bundle = task("bundle", Status::Done);
        bundle.options.mode = Mode::Pack;
        bundle.output_path = Some(empty_bundle.to_string_lossy().into_owned());
        let tasks = [video.clone(), bundle];

        let destination = directory.path().join("历史记录.JSON");
        fs::write(&destination, b"previous file").unwrap();
        assert!(write_export(&destination, ExportFormat::Csv, &tasks).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"previous file");
        assert_eq!(
            write_export(&destination, ExportFormat::Json, &tasks).unwrap(),
            2
        );
        let raw_json = fs::read_to_string(&destination).unwrap();
        assert!(!raw_json.contains("/private/default-destination"));
        let data: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(data[0]["title"], video.item.title);
        assert_eq!(data[0]["author"], "创作者");
        assert_eq!(data[0]["playlistIndex"], 4);
        assert_eq!(data[0]["publishedOn"], "2026-11-20");
        assert_eq!(data[0]["completedAt"], 1_795_175_260);
        assert_eq!(data[0]["durationSeconds"], 12.25);
        assert_eq!(data[0]["outputPath"], output.to_string_lossy().as_ref());
        assert_eq!(data[0]["outputState"], "present");
        assert_eq!(data[0]["skippedFragments"], true);
        assert!(data[1].get("skippedFragments").is_none());
        assert_eq!(data[0]["missingAttachments"], serde_json::json!(["cover"]));
        assert!(data[1].get("missingAttachments").is_none());
        assert_eq!(data[0]["recipe"]["container"], "mp4");
        assert_eq!(data[0]["subscriptionOrigins"][0]["name"], "=访谈合集");
        assert!(data[1].get("subscriptionOrigins").is_none());
        assert_eq!(data[1]["outputState"], "missing");
        assert!(data[1].get("publishedOn").is_none());
        assert!(data[1].get("completedAt").is_none());
        assert!(data[1].get("author").is_none());

        let destination = directory.path().join("历史记录.csv");
        assert_eq!(
            write_export(&destination, ExportFormat::Csv, &tasks).unwrap(),
            2
        );
        let csv = fs::read_to_string(destination).unwrap();
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("\"'＝公式,\"\"原文\"\"\n第二行\""));
        assert!(csv.contains("\"缺失\""));
        assert!(csv.contains("\"完成时间（Unix 秒，UTC）\""));
        assert!(csv.contains("\"1795175260\""));
        assert!(csv.contains("\"来源订阅\""));
        assert!(csv.contains("\"分片下载提示\""));
        assert!(csv.contains("\"已跳过缺失分片\""));
        assert!(csv.contains("\"保存时缺少\""));
        assert!(csv.contains("\"封面文件\""));
        assert!(csv.contains("\"'=访谈合集\""));
        assert_eq!(fs::read(output).unwrap(), b"media bytes");
    }
}
