use crate::{
    history_export::csv_row,
    model::{
        web_url, BatchMergeRequest, DownloadOptions, MediaAvailability, MediaItem, Subtitle,
        SubtitleChoice, Task,
    },
    output_inventory::source_page,
    portable_file,
    queue::{validate_enqueue, BatchOptions},
};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FORMAT: &str = "quickdownload-tasks";
const VERSION: u32 = 1;
const PLAN_VERSION: u32 = 2;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_TASKS: usize = 200;
const MAX_PLAN_ITEMS: usize = 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskRecipe {
    pub url: String,
    pub title: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<MediaAvailability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_status: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub douyin_guest_playback: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_choices: Vec<SubtitleChoice>,
    pub options: DownloadOptions,
}

impl From<&Task> for TaskRecipe {
    fn from(task: &Task) -> Self {
        Self::from_item(&task.item, task.options.clone())
    }
}

impl TaskRecipe {
    fn from_item(item: &MediaItem, options: DownloadOptions) -> Self {
        Self {
            url: item.url.clone(),
            title: item.title.clone(),
            source: item.source.clone(),
            author: item.author.clone(),
            duration: item.duration,
            source_index: item.source_index,
            playlist_title: item.playlist_title.clone(),
            published_on: item.published_on.clone(),
            availability: item.availability,
            playlist_index: item.playlist_index,
            live_status: item.live_status.clone().filter(|_| {
                options.live_limit_seconds.is_some()
                    && crate::live_recording::is_live_candidate(item)
            }),
            douyin_guest_playback: item.douyin_guest_playback,
            subtitle_choices: item
                .subtitles
                .iter()
                .map(|subtitle| SubtitleChoice {
                    id: subtitle.id.clone(),
                    automatic: subtitle.automatic,
                })
                .collect(),
            options,
        }
    }

    pub fn into_item_and_options(self) -> (MediaItem, DownloadOptions) {
        let Self {
            url,
            title,
            source,
            author,
            duration,
            source_index,
            playlist_title,
            published_on,
            availability,
            playlist_index,
            live_status,
            douyin_guest_playback,
            subtitle_choices,
            options,
        } = self;
        let item = MediaItem {
            url,
            title,
            source,
            author,
            source_description: None,
            creator: None,
            media_id: None,
            archive_keys: Vec::new(),
            source_index,
            playlist_title,
            duration,
            published_on,
            view_count: None,
            like_count: None,
            comment_count: None,
            license: None,
            availability,
            thumbnail: None,
            thumbnail_alternatives: Vec::new(),
            heights: Vec::new(),
            source_resolution: None,
            orientation: None,
            subtitles: subtitle_choices
                .into_iter()
                .map(|choice| Subtitle {
                    label: choice.id.clone(),
                    id: choice.id,
                    automatic: choice.automatic,
                    formats: Vec::new(),
                })
                .collect(),
            source_subtitle_match: None,
            is_flat: true,
            replay_chat: None,
            douyin_guest_playback,
            formats: Vec::new(),
            chapters: Vec::new(),
            link_times: Vec::new(),
            live_status,
            scheduled_live_at: None,
            playlist_index,
        };
        (item, options)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskBundle {
    format: String,
    version: u32,
    tasks: Vec<TaskRecipe>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanBundle {
    format: String,
    version: u32,
    plan: PlanPreferences,
    options: DownloadOptions,
    items: Vec<MediaItem>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TransferBundle {
    Tasks(TaskBundle),
    Plan(Box<PlanBundle>),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskImport {
    file_name: String,
    tasks: Vec<TaskRecipe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<RestoredPlan>,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlanPreferences {
    #[serde(skip_serializing_if = "Option::is_none")]
    scheduled_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_merge: Option<BatchMergeRequest>,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_failure_limit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    batch_success_limit: Option<u32>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    batch_stop_on_archive: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    batch_stop_on_filtered: bool,
}

impl PlanPreferences {
    fn validate(&self, items: &[MediaItem], options: &DownloadOptions) -> Result<(), String> {
        validate_enqueue(items, options, None, self.scheduled_at)?;
        self.batch_options().validate(options)
    }

    fn batch_options(&self) -> BatchOptions {
        BatchOptions {
            merge: self.batch_merge.clone(),
            failure_limit: self.batch_failure_limit,
            success_limit: self.batch_success_limit,
            stop_on_archive: self.batch_stop_on_archive,
            stop_on_filtered: self.batch_stop_on_filtered,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoredPlan {
    items: Vec<MediaItem>,
    options: DownloadOptions,
    preferences: PlanPreferences,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum PlanFormat {
    Json,
    Csv,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PlanExport {
    items: Vec<MediaItem>,
    options: DownloadOptions,
    preferences: PlanPreferences,
    pub format: PlanFormat,
}

impl PlanExport {
    pub fn encode(self) -> Result<(usize, Vec<u8>), String> {
        let count = self.items.len();
        let content = match self.format {
            PlanFormat::Json => encode_plan(self.items, self.options, self.preferences)?,
            PlanFormat::Csv => encode_selection_csv(&self.items)?,
        };
        Ok((count, content))
    }
}

fn clean_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .filter(|character| !character.is_control())
        .take(limit)
        .collect::<String>()
        .trim()
        .to_owned()
}

pub fn validate(tasks: &mut [TaskRecipe]) -> Result<(), String> {
    if !(1..=MAX_TASKS).contains(&tasks.len()) {
        return Err(format!("任务文件需包含 1 到 {MAX_TASKS} 项任务"));
    }
    for (index, task) in tasks.iter_mut().enumerate() {
        normalize_source(task, index + 1)?;
        task.options
            .validate()
            .map_err(|error| format!("第 {} 项的下载设置无效。{error}", index + 1))?;
    }
    Ok(())
}

fn normalize_source(task: &mut TaskRecipe, position: usize) -> Result<(), String> {
    task.live_status = task
        .live_status
        .take()
        .filter(|status| matches!(status.as_str(), "is_live" | "is_upcoming"));
    task.url = web_url(&task.url)
        .filter(|url| url.as_str().len() <= 16_384)
        .ok_or_else(|| format!("第 {position} 项需要有效的 HTTP 或 HTTPS 链接"))?
        .to_string();
    if task.playlist_index == Some(0) || task.source_index == Some(0) {
        return Err(format!("第 {position} 项的来源编号无效"));
    }
    if task
        .duration
        .is_some_and(|seconds| !seconds.is_finite() || seconds < 0.0)
    {
        return Err(format!("第 {position} 项的来源时长无效"));
    }
    task.title = clean_text(&task.title, 300);
    task.source = clean_text(&task.source, 120);
    task.author = task
        .author
        .as_deref()
        .map(|author| clean_text(author, 300))
        .filter(|author| !author.is_empty());
    task.playlist_title = task
        .playlist_title
        .as_deref()
        .map(|value| clean_text(value, 300))
        .filter(|value| !value.is_empty());
    task.published_on = task
        .published_on
        .take()
        .filter(|date| crate::model::valid_iso_date(date));
    if task.title.is_empty() {
        task.title = "未命名媒体".into();
    }
    if task.source.is_empty() {
        task.source = "其他来源".into();
    }
    task.subtitle_choices.retain(|choice| {
        !choice.id.is_empty()
            && choice.id.chars().count() <= 200
            && !choice.id.chars().any(char::is_control)
    });
    Ok(())
}

pub fn read_import(path: &Path) -> Result<TaskImport, String> {
    let bytes = portable_file::read_json(path, "任务文件", MAX_BYTES)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let bundle: TransferBundle = serde_json::from_slice(bytes)
        .map_err(|_| "无法读取任务文件，请选择 QuickDownload 的任务或计划 JSON")?;
    let (tasks, plan) = match bundle {
        TransferBundle::Tasks(mut bundle) => {
            check_format(&bundle.format, bundle.version, VERSION)?;
            validate(&mut bundle.tasks)?;
            (bundle.tasks, None)
        }
        TransferBundle::Plan(bundle) => {
            check_format(&bundle.format, bundle.version, PLAN_VERSION)?;
            let items = portable_items(bundle.items, &bundle.options)?;
            bundle.plan.validate(&items, &bundle.options)?;
            (
                vec![],
                Some(RestoredPlan {
                    items,
                    options: bundle.options,
                    preferences: bundle.plan,
                }),
            )
        }
    };
    Ok(TaskImport {
        file_name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        tasks,
        plan,
    })
}

pub fn encode(mut tasks: Vec<TaskRecipe>) -> Result<Vec<u8>, String> {
    validate(&mut tasks)?;
    encode_bundle(&TaskBundle {
        format: FORMAT.into(),
        version: VERSION,
        tasks,
    })
}

fn encode_plan(
    items: Vec<MediaItem>,
    options: DownloadOptions,
    preferences: PlanPreferences,
) -> Result<Vec<u8>, String> {
    let items = portable_items(items, &options)?;
    preferences.validate(&items, &options)?;
    encode_bundle(&PlanBundle {
        format: FORMAT.into(),
        version: PLAN_VERSION,
        plan: preferences,
        items,
        options,
    })
}

fn portable_items(
    items: Vec<MediaItem>,
    options: &DownloadOptions,
) -> Result<Vec<MediaItem>, String> {
    check_count(items.len(), MAX_PLAN_ITEMS, "下载计划")?;
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let mut recipe = TaskRecipe::from_item(&item, options.clone());
            normalize_source(&mut recipe, index + 1)?;
            let (mut portable, _) = recipe.into_item_and_options();
            portable.creator = item
                .creator
                .as_deref()
                .and_then(|text| crate::engine::format_label(text, 300));
            portable.license = item
                .license
                .as_deref()
                .and_then(|text| crate::engine::format_label(text, 240));
            portable.view_count = item
                .view_count
                .filter(|count| *count <= crate::model::MAX_SAFE_JSON_INTEGER);
            portable.like_count = item
                .like_count
                .filter(|count| *count <= crate::model::MAX_SAFE_JSON_INTEGER);
            portable.comment_count = item
                .comment_count
                .filter(|count| *count <= crate::model::MAX_SAFE_JSON_INTEGER);
            portable.replay_chat = item.replay_chat;
            portable.live_status = item
                .live_status
                .as_deref()
                .and_then(|text| crate::engine::format_label(text, 40));
            Ok(portable)
        })
        .collect()
}

fn check_format(format: &str, version: u32, expected: u32) -> Result<(), String> {
    if format != FORMAT {
        return Err("请选择 QuickDownload 任务或计划 JSON 文件".into());
    }
    if version != expected {
        return Err(format!("当前应用不支持版本 {version} 的任务文件"));
    }
    Ok(())
}

fn encode_bundle(bundle: &impl Serialize) -> Result<Vec<u8>, String> {
    let mut bytes =
        serde_json::to_vec_pretty(bundle).map_err(|error| format!("无法生成任务文件。{error}"))?;
    bytes.push(b'\n');
    portable_file::check_size(bytes.len() as u64, "任务文件", MAX_BYTES)?;
    Ok(bytes)
}

fn check_count(count: usize, max: usize, label: &str) -> Result<(), String> {
    if (1..=max).contains(&count) {
        Ok(())
    } else {
        Err(format!("{label}可保存 1 到 {max} 项条目"))
    }
}

fn encode_selection_csv(items: &[MediaItem]) -> Result<Vec<u8>, String> {
    check_count(items.len(), MAX_PLAN_ITEMS, "选集清单")?;
    let bytes = media_csv(items, |url| source_page(url).unwrap_or_default())?;
    portable_file::check_size(bytes.len() as u64, "选集清单", MAX_BYTES)?;
    Ok(bytes)
}

pub(crate) fn media_csv(
    items: &[MediaItem],
    shareable_source: impl Fn(&str) -> (String, Option<String>),
) -> Result<Vec<u8>, String> {
    let mut bytes = b"\xef\xbb\xbf".to_vec();
    csv_row(
        &mut bytes,
        &[
            "顺序",
            "标题",
            "平台",
            "作者",
            "合集",
            "选集编号",
            "发布日期",
            "时长（秒）",
            "播放量",
            "点赞量",
            "评论量",
            "许可",
            "来源网站",
            "来源链接",
        ],
    )
    .map_err(|_| "无法生成选集清单")?;
    fn number<T: ToString>(value: Option<T>) -> String {
        value.map_or_else(String::new, |number| number.to_string())
    }
    for (index, item) in items.iter().enumerate() {
        let (website, link) = shareable_source(&item.url);
        csv_row(
            &mut bytes,
            &[
                &(index + 1).to_string(),
                &clean_text(&item.title, 300),
                &clean_text(&item.source, 120),
                &clean_text(item.author.as_deref().unwrap_or_default(), 300),
                &clean_text(item.playlist_title.as_deref().unwrap_or_default(), 300),
                &number(item.source_index.or(item.playlist_index)),
                item.published_on
                    .as_deref()
                    .filter(|date| crate::model::valid_iso_date(date))
                    .unwrap_or_default(),
                &number(
                    item.duration
                        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0),
                ),
                &number(item.view_count),
                &number(item.like_count),
                &number(item.comment_count),
                &clean_text(item.license.as_deref().unwrap_or_default(), 240),
                &website,
                link.as_deref()
                    .filter(|url| url.len() <= 4096)
                    .unwrap_or_default(),
            ],
        )
        .map_err(|_| "无法生成选集清单")?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Tools,
        history_merge::MergeMode,
        model::{Mode, Settings},
        portable_file::write_json,
        queue::Queue,
        smoke::options,
        subscriptions::now_seconds,
    };
    use serde_json::{json, Value};
    use std::fs;

    fn sample(url: &str, title: &str, index: u32) -> MediaItem {
        serde_json::from_value(json!({
            "url": url, "title": title, "source": "课程站", "sourceIndex": index,
            "playlistIndex": index, "playlistTitle": "试听课程", "author": "讲师", "duration": 120.0,
            "thumbnail": "https://example.com/thumb?private=thumbnail-token", "heights": [1080],
            "thumbnailAlternatives": ["https://example.com/backup?private=backup-thumbnail-token"],
            "archiveKeys": ["fake archive-key"], "subtitles": [{"id":"zh", "label":"中文", "automatic":false}],
            "isFlat": false, "license": "CC BY 4.0", "publishedOn": "2026-11-20", "likeCount": 42,
            "availability": "unlisted",
        })).unwrap()
    }

    #[test]
    fn saved_plan_restores_order_and_options_at_the_current_queue_destination() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("计划.json");
            let url = "https://example.com/playlist?course=25";
            let items = vec![sample(url, "第二课", 2), sample(url, "第一课", 1)];
            let mut download = options(Mode::Video);
            download.include_subtitles = true;
            download.audio_preference.channels = Some(2);
            download.selection.orientation = Some(crate::model::video_picture::Orientation::Portrait);
            download.selection.allow_unknown_orientation = true;
            download.selection.metadata.skip_restricted = true;
            let preferences = PlanPreferences {
                scheduled_at: Some(now_seconds() + 3600),
                batch_merge: Some(BatchMergeRequest {
                    mode: MergeMode::Compatible,
                    title: Some("自定义课程合集".into()),
                }),
                batch_failure_limit: Some(3),
                batch_success_limit: Some(2),
                ..Default::default()
            };
            let bytes = encode_plan(items, download, preferences).unwrap();
            let serialized = String::from_utf8(bytes.clone()).unwrap();
            assert!(!serialized.contains("thumbnail-token"));
            assert!(!serialized.contains("thumbnailAlternatives"));
            assert!(!serialized.contains("fake archive-key"));
            assert_eq!(serialized.matches("\"options\"").count(), 1);
            write_json(&path, &bytes, "计划").unwrap();
            let imported = read_import(&path).unwrap();
            assert!(imported.tasks.is_empty());
            let restored = imported.plan.unwrap();
            assert!(restored.options.include_subtitles);
            assert_eq!(restored.options.audio_preference.channels, Some(2));
            assert_eq!(
                restored.options.selection.orientation,
                Some(crate::model::video_picture::Orientation::Portrait)
            );
            assert!(restored.options.selection.allow_unknown_orientation);
            assert!(restored.options.selection.metadata.skip_restricted);
            assert_eq!(restored.items[0].playlist_index, Some(2));
            assert_eq!(restored.items[1].playlist_index, Some(1));
            assert_eq!(restored.items[0].url, url);
            assert_eq!(restored.items[0].license.as_deref(), Some("CC BY 4.0"));
            assert_eq!(restored.items[0].availability, Some(MediaAvailability::Unlisted));

            let destination = directory.path().join("当前设备");
            let settings = Settings {
                destination: destination.to_string_lossy().into(),
                concurrency: 2,
                folder_by: Default::default(),
                connection: Default::default(),
                transcription: Default::default(),
            };
            let tools = Tools::discover(directory.path(), directory.path().join("cache"));
            let queue =
                Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
            queue.set_paused(true).unwrap();
            let preview = queue
                .preview_items(
                    restored.items.clone(),
                    restored.options.clone(),
                    None,
                    restored.preferences.scheduled_at,
                    restored.preferences.batch_options(),
                )
                .unwrap();
            let preview = serde_json::to_value(preview).unwrap();
            assert!(queue.snapshot().tasks.is_empty());
            assert_eq!(preview["rows"][0]["title"], "第二课");
            assert_eq!(preview["batchMerge"]["title"], "自定义课程合集");
            assert_eq!(
                preview["rows"][0]["destination"],
                destination.to_str().unwrap()
            );

            let result = queue
                .enqueue_items(
                    restored.items,
                    restored.options,
                    None,
                    restored.preferences.scheduled_at,
                    false,
                    restored.preferences.batch_options(),
                )
                .unwrap();
            let snapshot = queue.snapshot();
            let result = serde_json::to_value(result).unwrap();
            assert_eq!(result["added"], 2);
            let output = snapshot
                .tasks
                .iter()
                .find(|task| task.batch_merge.is_some())
                .unwrap();
            assert_eq!(output.scheduled_at, restored.preferences.scheduled_at);
            let inputs = &output.batch_merge.as_ref().unwrap().inputs;
            let input = snapshot
                .tasks
                .iter()
                .find(|task| task.id == inputs[0])
                .unwrap();
            assert_eq!(input.item.title, "第二课");
            assert_eq!(input.options.audio_preference.channels, Some(2));
            let batch = snapshot
                .download_batches
                .get(input.batch_id.as_deref().unwrap())
                .unwrap();
            assert_eq!(batch.failure_limit, Some(3));
            assert_eq!(batch.success_limit, Some(2));
        });
    }

    #[test]
    fn plan_rejects_unportable_settings_and_csv_uses_safe_source_citations() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("计划.json");
        let mut items = vec![
            sample(
                "https://www.youtube.com/watch?v=5eON_8rgKzk&token=private-token",
                "=公式标题",
                3,
            ),
            sample(
                "https://example.com/download?signature=url-secret",
                "其他条目",
                1,
            ),
        ];
        let csv = String::from_utf8(encode_selection_csv(&items).unwrap()).unwrap();
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("\"1\",\"'=公式标题\""));
        assert!(csv.contains("\"www.youtube.com\",\"https://www.youtube.com/watch?v=5eON_8rgKzk\""));
        assert!(csv.contains("\"example.com\",\"\""));
        assert!(!csv.contains("private-token") && !csv.contains("url-secret"));

        let bytes = encode_plan(
            items.clone(),
            options(Mode::Video),
            PlanPreferences {
                scheduled_at: Some(12),
                batch_stop_on_archive: true,
                ..Default::default()
            },
        )
        .unwrap();
        write_json(&path, &bytes, "计划").unwrap();
        let expired = read_import(&path).unwrap().plan.unwrap();
        assert_eq!(expired.preferences.scheduled_at, Some(12));
        assert!(expired.preferences.batch_stop_on_archive);
        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value["plan"]["destinationOverride"] = json!("/private/local-folder");
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(read_import(&path).is_err());
        items[1].url = "file:///private/session".into();
        assert!(
            encode_plan(items, options(Mode::Video), PlanPreferences::default())
                .unwrap_err()
                .contains("第 2 项")
        );
    }

    #[test]
    fn task_json_round_trips_indexed_choices_and_rejects_invalid_members() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("任务.JSON");
        let mut options = options(Mode::Video);
        options.hls_sections = vec![0, 2];
        let task = TaskRecipe {
            title: "节目".into(),
            url: "https://example.com/playlist?part=specific".into(),
            source: "Example".into(),
            author: None,
            duration: Some(15.0),
            source_index: Some(5),
            playlist_title: Some("课程合集".into()),
            published_on: Some("2026-10-26".into()),
            availability: Some(MediaAvailability::Unlisted),
            playlist_index: Some(8),
            live_status: None,
            douyin_guest_playback: false,
            subtitle_choices: vec![],
            options,
        };
        let bytes = encode(vec![task]).unwrap();
        write_json(&path, &bytes, "任务文件").unwrap();
        let imported = read_import(&path).unwrap();
        assert_eq!(imported.file_name, "任务.JSON");
        let (media, options) = imported
            .tasks
            .into_iter()
            .next()
            .unwrap()
            .into_item_and_options();
        assert_eq!(media.playlist_index, Some(8));
        assert_eq!(media.source_index, Some(5));
        assert_eq!(media.playlist_title.as_deref(), Some("课程合集"));
        assert_eq!(media.published_on.as_deref(), Some("2026-10-26"));
        assert_eq!(media.availability, Some(MediaAvailability::Unlisted));
        assert!(media.thumbnail.is_none());
        assert!(media.is_flat);
        assert_eq!(options.hls_sections, [0, 2]);

        let mut value: Value = serde_json::from_slice(&bytes).unwrap();
        value["version"] = json!(2);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(read_import(&path).err().unwrap().contains("不支持版本"));
        value["version"] = json!(VERSION);
        let mut extra = value["tasks"][0].clone();
        extra["url"] = json!("file:///private/session");
        value["tasks"].as_array_mut().unwrap().push(extra);
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(read_import(&path).err().unwrap().contains("第 2 项"));
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(read_import(&path).err().unwrap().contains("4 MiB"));
    }
}
