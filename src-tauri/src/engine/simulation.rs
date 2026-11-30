use super::{
    add_clip_arguments, component_messages, download_media_arguments, download_template,
    format_label, probe_http_status, set_media_target, subtitle_arguments, terminate,
    throttled_probe_hint, unavailable_preferred_format, Tools,
};
use crate::{
    advanced::FormatCheck,
    connection::Connection,
    diagnostics::DiagnosticTrace,
    model::{audio_preference::Fallback, web_url, DownloadOptions, MediaItem, Mode, SubtitleSelection},
    queue::{Queue, SiteProbeResult},
    site_limits,
};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsString,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::Semaphore,
    task::JoinSet,
    time::{timeout_at, Instant},
};

mod processing;
mod sidecars;
use processing::Step;
use sidecars::{PlannedSidecar, SidecarMetadata};

const ITEM_LIMIT: usize = 12;
const OUTPUT_LIMIT: usize = 256 * 1024;
const LOG_LIMIT: usize = 32 * 1024;
const MAX_SAFE_BYTES: u64 = (1 << 53) - 1;
const ITEM_TIMEOUT: Duration = Duration::from_secs(12);
const PLAN_TIMEOUT: Duration = Duration::from_secs(36);
const TIMEOUT: &str = "获取预览详情超时，可继续使用下载计划或稍后重试。";
const LIVE: &str = "直播的文件名与大小会在录制或下载时确认。";
const TEMPLATE: &str = r#"video:QD_PLAN {"media":%(.{filename,ext,id,format_id,filesize,filesize_approx,vcodec,acodec,live_status,width,height,fps,dynamic_range,protocol,language,format_note,audio_channels})j,"tracks":%(requested_formats.:.{format_id,filesize,filesize_approx,vcodec,acodec,width,height,fps,dynamic_range,protocol,language,format_note,audio_channels})j,"subtitle_formats":%(requested_subtitles.:.ext)j"#;
const PREFIX: &str = "QD_PLAN ";
static SLOTS: Semaphore = Semaphore::const_new(4);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimulationReport {
    rows: Vec<PlanRow>,
    skipped_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanRow {
    key: String,
    files: Vec<PlannedFile>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sidecars: Vec<PlannedSidecar>,
    #[serde(flatten)]
    source_size: SourceSize,
    source_id: Option<String>,
    format_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tracks: Vec<PlannedTrack>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    video_audio: Vec<VideoAudio>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    subtitle_formats: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    processing: Vec<Step>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format_check: Option<FormatCheck>,
    warning: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    filtered: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_limited_until: Option<u64>,
}

impl PlanRow {
    fn warning(key: String, warning: impl Into<String>) -> Self {
        Self {
            key,
            files: Vec::new(),
            sidecars: Vec::new(),
            source_size: SourceSize::default(),
            source_id: None,
            format_ids: Vec::new(),
            tracks: Vec::new(),
            video_audio: Vec::new(),
            subtitle_formats: Vec::new(),
            processing: Vec::new(),
            format_check: None,
            warning: Some(warning.into()),
            filtered: false,
            rate_limited_until: None,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct SourceSize {
    source_bytes: Option<u64>,
    approximate: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    source_size_incomplete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum VideoAudio {
    Source,
    Merge,
    Silent,
    Unknown,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlannedFile {
    name: String,
    bytes: Option<u64>,
    approximate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_audio: Option<VideoAudio>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    processing: Vec<Step>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlannedTrack {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_codec: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_channels: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dynamic_range: Option<&'static str>,
}

#[derive(Deserialize)]
struct SelectedOutput {
    media: SelectedMedia,
    tracks: Vec<SourceTrack>,
    #[serde(default)]
    subtitle_formats: Vec<String>,
    #[serde(flatten)]
    sidecar_metadata: SidecarMetadata,
}

#[derive(Deserialize)]
struct SelectedMedia {
    filename: Option<String>,
    ext: Option<String>,
    id: Option<String>,
    live_status: Option<String>,
    #[serde(flatten)]
    source: SourceTrack,
}

#[derive(Deserialize)]
struct SourceTrack {
    format_id: Option<String>,
    filesize: Option<Number>,
    filesize_approx: Option<Number>,
    vcodec: Option<String>,
    acodec: Option<String>,
    width: Option<Number>,
    height: Option<Number>,
    fps: Option<f64>,
    dynamic_range: Option<String>,
    protocol: Option<String>,
    language: Option<String>,
    format_note: Option<String>,
    audio_channels: Option<Number>,
}

impl SourceTrack {
    fn audio_channels(&self) -> Option<u64> {
        self.audio_channels
            .as_ref()
            .filter(|_| self.acodec.as_deref() != Some("none"))
            .and_then(Number::as_u64)
            .filter(|count| *count > 0)
    }

    fn fps(&self) -> Option<f64> {
        self.fps.filter(|value| *value > 0.0)
    }

    fn has_video(&self) -> bool {
        let has_dimensions = [self.width.as_ref(), self.height.as_ref()]
            .into_iter()
            .flatten()
            .any(|size| size.as_f64().is_some_and(|value| value > 0.0));
        self.vcodec.as_deref() != Some("none") && (known_codec(self.vcodec.as_deref()) || has_dimensions)
    }

    fn kind(&self) -> &'static str {
        let no_video = self.vcodec.as_deref() == Some("none");
        let has_video = self.has_video();
        let no_audio = self.acodec.as_deref() == Some("none");
        let has_audio = known_codec(self.acodec.as_deref()) || self.audio_channels().is_some();
        let hls_audio = no_video
            && !no_audio
            && self
                .protocol
                .as_deref()
                .is_some_and(|protocol| protocol.starts_with("m3u8"));
        if has_video && has_audio {
            "muxed"
        } else if has_video && no_audio {
            "video"
        } else if (no_video && has_audio) || hls_audio {
            "audio"
        } else {
            "unknown"
        }
    }

    fn description(&self, id: &str) -> PlannedTrack {
        let kind = self.kind();
        let has_video = self.has_video();
        let dimension = |size: Option<&Number>| {
            size.filter(|_| has_video)
                .and_then(Number::as_u64)
                .filter(|value| *value > 0)
        };
        PlannedTrack {
            id: id.to_owned(),
            kind,
            width: dimension(self.width.as_ref()),
            height: dimension(self.height.as_ref()),
            fps: self.fps().filter(|_| has_video),
            dynamic_range: self
                .dynamic_range
                .as_deref()
                .filter(|_| has_video)
                .and_then(crate::model::video_picture::dynamic_range),
            language: self
                .language
                .as_deref()
                .and_then(|value| format_label(value, 24)),
            note: self
                .format_note
                .as_deref()
                .and_then(|value| format_label(value, 120)),
            video_codec: self
                .vcodec
                .as_deref()
                .filter(|_| has_video)
                .and_then(|value| format_label(value, 64)),
            audio_codec: self
                .acodec
                .as_deref()
                .filter(|_| known_codec(self.acodec.as_deref()))
                .and_then(|value| format_label(value, 64)),
            audio_channels: self.audio_channels(),
        }
    }
}

pub(crate) fn describe_saved_track(document: &serde_json::Value) -> Option<PlannedTrack> {
    let label = |key: &str| {
        document[key]
            .as_str()
            .filter(|value| !value.contains("://"))
            .map(str::to_owned)
    };
    let number = |key: &str| document[key].as_number().cloned();
    let id = document["format_id"].as_str()?.trim();
    if id.is_empty() || id.len() > 512 || id.contains("://") || id.chars().any(char::is_control) {
        return None;
    }
    let track = SourceTrack {
        format_id: None,
        filesize: None,
        filesize_approx: None,
        vcodec: label("vcodec"),
        acodec: label("acodec"),
        width: number("width"),
        height: number("height"),
        fps: document["fps"].as_f64(),
        dynamic_range: label("dynamic_range"),
        protocol: label("protocol"),
        language: label("language"),
        format_note: label("format_note"),
        audio_channels: number("audio_channels"),
    };
    Some(track.description(id))
}

fn known_codec(codec: Option<&str>) -> bool {
    codec.is_some_and(|codec| !matches!(codec.trim(), "" | "none" | "unknown" | "NA"))
}

fn video_audio_for(selected: &[SourceTrack]) -> VideoAudio {
    if !selected.iter().any(SourceTrack::has_video) {
        return VideoAudio::Unknown;
    }
    if selected.iter().any(|track| track.kind() == "audio") {
        VideoAudio::Merge
    } else if selected.iter().any(|track| track.kind() == "muxed") {
        VideoAudio::Source
    } else if selected.iter().all(|track| track.kind() == "video") {
        VideoAudio::Silent
    } else {
        VideoAudio::Unknown
    }
}

impl Tools {
    pub async fn simulate_download_plan(
        &self,
        items: Vec<MediaItem>,
        options: DownloadOptions,
        connection: Connection,
        queue: Option<&Queue>,
    ) -> Result<SimulationReport, String> {
        if items.is_empty() {
            return Err("请选择至少一个条目预览".into());
        }
        if !options.hls_sections.is_empty() && items.len() != 1 {
            return Err("每次为一条媒体预览 HLS 分段".into());
        }
        options.validate()?;
        connection.validate()?;
        connection.validate_download_speed(&options.transfer)?;
        let deadline = Instant::now() + PLAN_TIMEOUT;
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        let mut skipped_count = 0;
        let mut groups = Vec::<Vec<_>>::new();
        let mut sites = BTreeMap::new();
        for item in items {
            let key = item.identity();
            if !seen.insert(key.clone()) {
                continue;
            }
            if rows.len() == ITEM_LIMIT {
                skipped_count += 1;
                continue;
            }
            let index = rows.len();
            rows.push(PlanRow::warning(key, "暂时无法获取预览详情。"));
            let group = queue
                .and_then(|_| site_limits::site_for_url(&item.url))
                .map_or(groups.len(), |site| {
                    *sites.entry(site).or_insert(groups.len())
                });
            if group == groups.len() {
                groups.push(Vec::new());
            }
            groups[group].push((index, item));
        }
        let mut jobs = JoinSet::new();
        for group in groups {
            let (tools, options, connection, queue) = (
                self.clone(),
                options.clone(),
                connection.clone(),
                queue.cloned(),
            );
            jobs.spawn(async move {
                let mut completed = Vec::with_capacity(group.len());
                for (index, item) in group {
                    let row = tools
                        .simulate_item(&item, &options, &connection, deadline, queue.as_ref())
                        .await
                        .unwrap_or_else(|warning| PlanRow::warning(item.identity(), warning));
                    completed.push((index, row));
                }
                completed
            });
        }
        while let Some(result) = jobs.join_next().await {
            if let Ok(group) = result {
                for (index, row) in group {
                    rows[index] = row;
                }
            }
        }
        Ok(SimulationReport {
            rows,
            skipped_count,
        })
    }

    async fn simulate_item(
        &self,
        item: &MediaItem,
        options: &DownloadOptions,
        connection: &Connection,
        deadline: Instant,
        queue: Option<&Queue>,
    ) -> Result<PlanRow, String> {
        let url = web_url(&item.url).ok_or("下载条目包含无效链接。")?;
        if item.playlist_index == Some(0) {
            return Err("下载条目包含无效的播放列表编号。".into());
        }
        if let Some(reason) = options.selection.known_rejection(item) {
            return Ok(PlanRow {
                filtered: true,
                ..PlanRow::warning(item.identity(), reason.message())
            });
        }
        if options.mode == Mode::Chat {
            crate::replay_chat::validate_source(item)?;
        }
        crate::live_recording::validate_source(options, item)?;
        if options.live_limit_seconds.is_some()
            || item.live_status.as_deref() == Some("is_upcoming")
            || (item.live_status.as_deref() == Some("is_live") && options.selection.is_empty())
        {
            return Err(LIVE.into());
        }
        if options.advanced.format_selector() == Some("-") {
            return Err("交互式格式选择无法在下载计划中模拟。".into());
        }
        let _slot = timeout_at(deadline, SLOTS.acquire())
            .await
            .map_err(|_| TIMEOUT)?
            .map_err(|_| "暂时无法运行下载模拟。")?;
        let deadline = deadline.min(Instant::now() + ITEM_TIMEOUT);
        let permit = match queue
            .zip(site_limits::site_for_url(url.as_str()))
            .map(|(queue, site)| queue.begin_site_probe(site))
            .transpose()
        {
            Ok(permit) => permit,
            Err(wait) => {
                let mut row = PlanRow::warning(item.identity(), wait.message);
                row.rate_limited_until = wait.until;
                return Ok(row);
            }
        };
        let result = self
            .simulate_source(item, url.as_str(), options, connection, deadline)
            .await;
        let Some(permit) = permit else {
            return result;
        };
        let warning = match &result {
            Ok(row) => row.warning.as_deref(),
            Err(warning) => Some(warning.as_str()),
        };
        let outcome = if warning.and_then(probe_http_status) == Some(429) {
            SiteProbeResult::Limited
        } else if result.is_ok() {
            SiteProbeResult::Accepted
        } else {
            SiteProbeResult::Inconclusive
        };
        let until = permit.complete(outcome)?;
        match (result, until) {
            (Ok(mut row), until) => {
                row.rate_limited_until = until;
                Ok(row)
            }
            (Err(warning), Some(until)) => {
                let mut row = PlanRow::warning(item.identity(), warning);
                row.rate_limited_until = Some(until);
                Ok(row)
            }
            (Err(warning), None) => Err(warning),
        }
    }

    async fn simulate_source(
        &self,
        item: &MediaItem,
        url: &str,
        options: &DownloadOptions,
        connection: &Connection,
        deadline: Instant,
    ) -> Result<PlanRow, String> {
        let subtitle_filter = options.selection.source_subtitle_filter.as_ref();
        let available_subtitles = if options.wants_subtitles() || subtitle_filter.is_some() {
            let probe = timeout_at(
                deadline,
                self.probe_subtitle_tracks(item, connection, options.transfer.extractor_retry, subtitle_filter),
            )
            .await
            .map_err(|_| TIMEOUT)??;
            if probe.rate_limited {
                return Err(throttled_probe_hint(&item.url).into());
            }
            if !probe.source_matches {
                return Ok(PlanRow {
                    filtered: true,
                    ..PlanRow::warning(item.identity(), crate::selection::Rejection::SourceSubtitles.message())
                });
            }
            if options.wants_subtitles() { probe.tracks } else { Vec::new() }
        } else {
            Vec::new()
        };
        let site = site_limits::site_for_url(url);
        let mut prepared = connection.prepare_for_download(&options.transfer, site.as_deref())?;
        self.apply_video_password(url, &mut prepared).await?;
        prepared.bypass_cache();
        let (mut command, _cache) = self.command(&prepared).await?;
        let _source_cover = options
            .advanced
            .thumbnail_choice
            .as_ref()
            .filter(|choice| choice.matches(item))
            .map(|choice| crate::source_cover::configure(&mut command, choice))
            .transpose()?;
        let ranges = options.clip_ranges();
        let subtitle_selection = options.subtitle_selection();
        let subtitles = subtitle_selection.for_item(&available_subtitles);
        let skip_source_subtitles = options.wants_subtitles()
            && matches!(subtitle_selection, SubtitleSelection::Priority(_))
            && subtitles.is_empty()
            && !options.needs_transcription(false);
        if skip_source_subtitles && options.exports_only_subtitles() {
            return Ok(PlanRow {
                filtered: true,
                ..PlanRow::warning(
                    item.identity(),
                    crate::selection::Rejection::SubtitleLanguage.message(),
                )
            });
        }
        let print = format!(
            "{TEMPLATE}{}}}",
            sidecars::print_fields(options, &subtitles)
        );
        command.args([
            "--simulate",
            "--windows-filenames",
            "--print",
            &print,
            "--output",
            &download_template(options, ranges.len()),
        ]);
        set_media_target(&mut command, item.playlist_index);
        if item.playlist_index.is_none() {
            // An explicit playlist URL may still be treated as a playlist by its extractor.
            command.args(["--playlist-items", "1"]);
        }
        command.args(options.advanced.filename_context_arguments(item));
        command.args(options.advanced.filename_arguments()?);
        command.args(crate::replay_chat::selection_arguments(options, item));
        if !options.selection.is_empty() {
            command.arg("--no-quiet");
        }
        command.args(options.advanced.format_arguments());
        let format_check = options.advanced.format_check().filter(|check| {
            matches!(check, FormatCheck::Selected | FormatCheck::All)
                && !is_live(item.live_status.as_deref())
        });
        let probe_directory = format_check
            .map(|_| tempfile::tempdir())
            .transpose()
            .map_err(|_| "无法创建轨道试读的临时目录。")?;
        if let Some(directory) = &probe_directory {
            // Format checks can leave partial samples even in simulation mode.
            let mut path = OsString::from("temp:");
            path.push(directory.path());
            command.arg("--paths").arg(path);
        } else {
            // Keep ordinary metadata previews from probing any media.
            command.arg("--no-check-formats");
        }
        if options.advanced.live_from_start {
            command.arg("--live-from-start");
        }
        let _format_resources = download_media_arguments(&mut command, options, false)?;
        if !subtitles.is_empty() {
            command.args(subtitle_arguments(
                &subtitles,
                subtitle_selection == SubtitleSelection::AllManual,
                crate::subtitle_formats::download_format(
                    &options.subtitle_format,
                    !ranges.is_empty(),
                ),
                &options.subtitle_source_formats,
                self.ffmpeg.is_some(),
                options.advanced.embed_subtitles,
                options.saves_subtitle_sidecars(),
            )?);
        }
        add_clip_arguments(&mut command, &ranges, options.fast_clip);
        if let Some(chapter) = options.advanced.chapter_filter() {
            command.arg(format!("--download-sections={chapter}"));
        }
        let _input = timeout_at(
            deadline,
            self.set_download_input(&mut command, item, connection),
        )
        .await
        .map_err(|_| TIMEOUT)??;
        let (status, out, err) = run(command, deadline).await?;
        let message = String::from_utf8_lossy(&err);
        let limited =
            component_messages(&message).any(|message| probe_http_status(message) == Some(429));
        let throttle_hint = throttled_probe_hint(url);
        if !status.success() {
            if limited {
                return Err(throttle_hint.into());
            }
            if message.contains(crate::source_cover::UNAVAILABLE) {
                return Err(crate::source_cover::UNAVAILABLE.into());
            }
            if let Some(hint) = crate::video_password::hint(&message) {
                return Err(hint.into());
            }
            if let Some(hint) = unavailable_preferred_format(options, &message) {
                return Err(hint.into());
            }
            if format_check.is_some() && message.contains("Requested format is not available") {
                return Err("试读后没有可用的所选轨道。可更换画质或格式，或稍后重试。".into());
            }
            return Err(DiagnosticTrace::legacy(&message).summary());
        }
        let out = String::from_utf8_lossy(&out);
        let selections = out
            .lines()
            .filter_map(|line| line.strip_prefix(PREFIX))
            .map(serde_json::from_str)
            .collect::<Result<Vec<SelectedOutput>, _>>()
            .map_err(|_| {
                if limited {
                    throttle_hint
                } else {
                    "下载组件返回的模拟结果无法读取。"
                }
            })?;
        if selections.is_empty() {
            if limited {
                return Err(throttle_hint.into());
            }
            if let Some(reason) = out
                .lines()
                .find_map(|line| options.selection.rejection(line))
            {
                return Ok(PlanRow {
                    filtered: true,
                    ..PlanRow::warning(item.identity(), reason.message())
                });
            }
            if options.mode == Mode::Chat {
                return Err(crate::replay_chat::MISSING.into());
            }
            return Err("下载组件未确认所选媒体或轨道。".into());
        }
        let mut row = summarize(
            item.identity(),
            options,
            &selections,
            format_check.filter(|_| !limited),
            !subtitles.is_empty(),
        );
        if options.transfer.http_connections.is_some() {
            let direct = selections.iter().any(|selection| {
                let tracks = if selection.tracks.is_empty() {
                    std::slice::from_ref(&selection.media.source)
                } else {
                    &selection.tracks
                };
                tracks
                    .iter()
                    .any(|track| matches!(track.protocol.as_deref(), Some("http" | "https")))
            });
            let notice = if crate::live_recording::is_live_candidate(item)
                || !crate::http_accelerator::source_compatible(options, options.size_limits)
                || !crate::http_accelerator::connection_compatible(connection, site.as_deref())
            {
                Some("此下载范围或网络设置沿用相应的下载方式。")
            } else if !direct {
                Some("已选轨道使用各自的流媒体下载器。")
            } else if self.aria2_path().is_none() {
                Some("请在「下载网络」或「设置 → 下载工具」启用多连接组件后执行此计划。")
            } else {
                None
            };
            if let Some(notice) = notice {
                row.warning = Some(match row.warning {
                    Some(warning) => format!("{notice} {warning}"),
                    None => notice.into(),
                });
            }
        }
        if skip_source_subtitles {
            let notice = "未匹配字幕语种，将继续保存其余内容。";
            row.warning = Some(match row.warning {
                Some(warning) => format!("{notice} {warning}"),
                None => notice.into(),
            });
        }
        if limited {
            row.warning = Some(match row.warning {
                Some(warning) => format!("{throttle_hint} {warning}"),
                None => throttle_hint.into(),
            });
        }
        Ok(row)
    }
}

async fn run(
    mut command: Command,
    deadline: Instant,
) -> Result<(ExitStatus, Vec<u8>, Vec<u8>), String> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "无法启动 yt-dlp 下载模拟。")?;
    let pid = child.id();
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let result = timeout_at(deadline, async {
        tokio::try_join!(
            async {
                child
                    .wait()
                    .await
                    .map_err(|_| "无法读取下载模拟的运行状态。")
            },
            read_bounded(stdout, OUTPUT_LIMIT),
            read_bounded(stderr, LOG_LIMIT),
        )
    })
    .await;
    match result {
        Ok(Ok(output)) => Ok(output),
        error => {
            terminate(&mut child, pid).await;
            Err(error.ok().and_then(Result::err).unwrap_or(TIMEOUT).into())
        }
    }
}

async fn read_bounded(
    reader: impl AsyncRead + Unpin,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "无法读取下载模拟的信息。")?;
    if bytes.len() > limit {
        return Err("模拟结果过多，请缩小所选格式或片段范围。");
    }
    Ok(bytes)
}

fn is_live(status: Option<&str>) -> bool {
    matches!(status, Some("is_live" | "is_upcoming"))
}

fn summarize(
    key: String,
    options: &DownloadOptions,
    selections: &[SelectedOutput],
    format_check: Option<FormatCheck>,
    subtitles_selected: bool,
) -> PlanRow {
    if selections
        .iter()
        .any(|selection| is_live(selection.media.live_status.as_deref()))
    {
        return PlanRow::warning(key, LIVE);
    }
    if !options.hls_sections.is_empty() && selections.len() != options.hls_sections.len() {
        return PlanRow::warning(key, "所选 HLS 分段已变化，请重新识别清单。");
    }
    let mut warnings = Vec::new();
    let mut format_ids = Vec::new();
    let mut track_details = Vec::new();
    let mut video_audio = Vec::new();
    let mut tracks = Vec::new();
    let mut files = Vec::new();
    let mut filenames = HashSet::new();
    let mut track_ids = HashSet::new();
    let mut subtitle_formats = Vec::new();
    let includes_media = options.wants_video() || options.mode == Mode::Audio;
    let extras = processing::extra_steps(
        options,
        includes_media,
        subtitles_selected,
        options.needs_transcription(subtitles_selected),
    );
    let mut processing = Vec::new();
    let picture_preference = options.active_video_picture_preference();
    let mut picture_fallback = false;
    let preferred_channels = options
        .active_audio_preference()
        .filter(|preference| preference.fallback == Fallback::Automatic)
        .and_then(|preference| preference.channels)
        .map(u64::from);
    let mut channels_fallback = false;
    let source_id = selections[0]
        .media
        .id
        .as_deref()
        .filter(|id| {
            safe_identifier(id)
                && selections
                    .iter()
                    .all(|selection| selection.media.id.as_deref() == Some(id))
        })
        .map(str::to_owned);
    for selection in selections {
        if options.saves_native_subtitles() {
            for format in selection
                .subtitle_formats
                .iter()
                .filter_map(|value| crate::subtitle_formats::source_extension(value))
            {
                if !subtitle_formats.contains(&format) {
                    subtitle_formats.push(format);
                }
            }
        }
        if !includes_media {
            continue;
        }
        let selected_tracks = if selection.tracks.is_empty() {
            std::slice::from_ref(&selection.media.source)
        } else {
            &selection.tracks
        };
        channels_fallback |= preferred_channels.is_some_and(|count| {
            !selected_tracks
                .iter()
                .any(|track| track.audio_channels() == Some(count))
        });
        let selected_audio = options.wants_video().then(|| video_audio_for(selected_tracks));
        if let Some(audio) = selected_audio.filter(|audio| !video_audio.contains(audio)) {
            video_audio.push(audio);
        }
        let mut steps = processing::media_steps(&selection.media, selected_tracks, options);
        if !extras.is_empty() {
            steps.retain(|step| *step != Step::Save);
        }
        for &step in &steps {
            if !processing.contains(&step) {
                processing.push(step);
            }
        }
        for track in selected_tracks {
            if let Some(id) = track.format_id.as_deref().filter(|id| safe_identifier(id)) {
                if !track_ids.insert(id) {
                    continue;
                }
                format_ids.push(id.to_owned());
                let description = track.description(id);
                picture_fallback |= !matches!(description.kind, "audio")
                    && picture_preference.is_some_and(|preference| {
                        !preference.required
                            && !preference.matches(track.dynamic_range.as_deref(), track.fps())
                    });
                track_details.push(description);
            }
            tracks.push(track);
        }
        if !options.advanced.split_chapters {
            if let Some(name) = expected_filename(&selection.media, options) {
                if filenames.insert(name.clone()) {
                    files.push(PlannedFile {
                        name,
                        bytes: None,
                        approximate: false,
                        video_audio: selected_audio,
                        processing: steps,
                    });
                } else if let Some(file) = files.iter_mut().find(|file| file.name == name) {
                    if file.video_audio != selected_audio {
                        file.video_audio = Some(VideoAudio::Unknown);
                    }
                }
            }
        }
    }
    if options.advanced.split_chapters {
        warnings.push("按章节拆分的文件名和大小会在处理时确认。");
    } else if includes_media && files.len() != selections.len() {
        warnings.push("部分成品名称会在实际下载或处理时确认。");
    }
    if picture_fallback {
        warnings.push("未匹配所设画面规格，选用了其他可用轨道。请核对所选轨道。");
    }
    if channels_fallback {
        warnings.push("未匹配所选声道，已按自动选轨处理。请核对所选轨道。");
    }
    let sidecars = sidecars::planned_files(options, selections, &mut warnings);
    if options.wants_pack_audio() {
        warnings.push("独立音轨从最终视频导出，文件数量、名称与大小在处理后确认。");
    }
    if video_audio.contains(&VideoAudio::Silent)
        && (options.wants_pack_audio() || options.needs_transcription(subtitles_selected))
    {
        warnings.push("所选设置需要音轨。请为预计无音轨的成品改选含音轨的格式。");
    }
    let source_size = if !includes_media {
        SourceSize::default()
    } else if options.has_clips() || options.advanced.chapter_filter().is_some() {
        warnings.push("截取时的源大小取决于切点和媒体协议。");
        SourceSize::default()
    } else if !options.hls_sections.is_empty() {
        warnings.push("各 HLS 分段的大小会在实际下载时确认。");
        SourceSize::default()
    } else if source_id.is_some() {
        source_size(&tracks)
    } else {
        SourceSize::default()
    };
    processing.extend(extras);
    PlanRow {
        key,
        files,
        sidecars,
        source_size,
        source_id,
        format_ids,
        tracks: track_details,
        video_audio,
        subtitle_formats,
        processing,
        format_check,
        warning: (!warnings.is_empty()).then(|| warnings.join(" ")),
        filtered: false,
        rate_limited_until: None,
    }
}

fn safe_identifier(id: &str) -> bool {
    !id.is_empty() && id.len() <= 120 && !id.chars().any(char::is_control)
}

fn source_size(tracks: &[&SourceTrack]) -> SourceSize {
    let mut approximate = false;
    let mut incomplete = false;
    let bytes = tracks
        .iter()
        .try_fold(0_u64, |total, track| {
            let exact = track
                .filesize
                .as_ref()
                .and_then(Number::as_u64)
                .filter(|size| (1..=MAX_SAFE_BYTES).contains(size));
            let size = if let Some(bytes) = exact {
                bytes
            } else if let Some(estimate) = track
                .filesize_approx
                .as_ref()
                .and_then(Number::as_f64)
                .filter(|value| (1.0..=MAX_SAFE_BYTES as f64).contains(value))
            {
                approximate = true;
                estimate.round() as u64
            } else {
                incomplete = true;
                return Some(total);
            };
            total
                .checked_add(size)
                .filter(|value| *value <= MAX_SAFE_BYTES)
        })
        .filter(|bytes| *bytes > 0);
    SourceSize {
        source_bytes: bytes,
        approximate: bytes.is_some() && approximate,
        source_size_incomplete: bytes.is_some() && incomplete,
    }
}

fn source_filename_parts(media: &SelectedMedia) -> Option<(&str, &str)> {
    let path = media.filename.as_deref()?;
    if path.is_empty()
        || path.len() > 240
        || path.contains(['/', '\\'])
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let (basename, selected_ext) = path.rsplit_once('.')?;
    if basename.is_empty()
        || media.ext.as_deref() != Some(selected_ext)
        || selected_ext.is_empty()
        || selected_ext.len() > 12
        || !selected_ext
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    Some((basename, selected_ext))
}

fn expected_filename(media: &SelectedMedia, options: &DownloadOptions) -> Option<String> {
    let (basename, selected_ext) = source_filename_parts(media)?;
    let extension = if options.wants_video() {
        if options.uses_original_media() {
            selected_ext
        } else {
            &options.container
        }
    } else {
        match options.audio_format.as_str() {
            "best" => return None,
            "original"
                if media.source.vcodec.as_deref() == Some("none")
                    && media
                        .source
                        .acodec
                        .as_deref()
                        .is_some_and(|codec| codec != "none") =>
            {
                selected_ext
            }
            "original" => return None,
            format => crate::model::audio_formats::Format::find(format)?.extension?,
        }
    };
    Some(format!("{basename}.{extension}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn simulation_reports_muxed_source_channels_and_warns_on_fallback() {
        let mut options = crate::smoke::options(Mode::Video);
        options.audio_preference.channels = Some(2);
        for (channels, expected_warning) in [(Some(2), false), (Some(6), true), (None, true)] {
            let selection = serde_json::from_value(json!({
                "media": {
                    "id": "test", "filename": "test.mp4", "ext": "mp4", "format_id": "muxed",
                    "width": 640, "height": 360, "acodec": "aac", "audio_channels": channels
                },
                "tracks": [],
            }))
            .unwrap();
            let row = summarize("test".into(), &options, &[selection], None, false);
            let row = serde_json::to_value(row).unwrap();
            assert_eq!(row["tracks"][0]["audioChannels"], json!(channels));
            assert_eq!(row["tracks"][0]["kind"], "muxed");
            assert_eq!(
                row["warning"]
                    .as_str()
                    .is_some_and(|warning| warning.contains("未匹配所选声道")),
                expected_warning
            );
        }
    }

    #[test]
    fn simulation_sums_reported_tracks_and_keeps_unknown_and_estimated_distinct() {
        let selection = |tracks| {
            serde_json::from_value::<SelectedOutput>(json!({
                "media": {"id": "test", "filename": "testing.mp4", "ext": "mp4", "format_id": "v+a", "filesize": 99999},
                "tracks": tracks
            })).unwrap()
        };
        let options = crate::smoke::options(Mode::Video);

        let exact =
            selection(json!([{"format_id":"v","filesize":1000}, {"format_id":"a","filesize":300}]));
        let exact = summarize("test".into(), &options, &[exact], None, false);
        assert_eq!(exact.source_size.source_bytes, Some(1300));
        assert!(!exact.source_size.approximate);
        assert!(!exact.source_size.source_size_incomplete);
        assert_eq!(exact.files[0].bytes, None);
        assert_eq!(exact.format_ids, ["v", "a"]);
        assert_eq!(exact.source_id.as_deref(), Some("test"));
        assert_eq!(exact.processing, [Step::MergeTracks]);

        let mixed = selection(json!([
            {"format_id":"v","filesize":1000}, {"format_id":"a","filesize_approx":300.5},
            {"format_id":"v","filesize":1000}
        ]));
        let mixed = summarize(
            "test".into(),
            &options,
            &[mixed],
            Some(FormatCheck::Selected),
            false,
        );
        assert_eq!(mixed.source_size.source_bytes, Some(1301));
        assert!(mixed.source_size.approximate);
        assert!(!mixed.source_size.source_size_incomplete);
        assert!(matches!(mixed.format_check, Some(FormatCheck::Selected)));

        let partial = |track: serde_json::Value| {
            let selected = selection(json!([{"format_id":"a"}, track]));
            let row = summarize("test".into(), &options, &[selected], None, false);
            serde_json::to_value(row).unwrap()
        };
        let exact_partial = partial(json!({"format_id":"v","filesize":1000}));
        assert_eq!(exact_partial["sourceBytes"], 1000);
        assert_eq!(exact_partial["approximate"], false);
        assert_eq!(exact_partial["sourceSizeIncomplete"], true);

        let approx_partial = partial(json!({"format_id":"v","filesize_approx":1300.7}));
        assert_eq!(approx_partial["sourceBytes"], 1301);
        assert_eq!(approx_partial["approximate"], true);
        assert_eq!(approx_partial["sourceSizeIncomplete"], true);

        let unknown = partial(json!({"format_id":"v","filesize":0,"filesize_approx":-1}));
        assert!(unknown["sourceBytes"].is_null());
        assert!(unknown.get("sourceSizeIncomplete").is_none());
    }

    #[test]
    fn video_plan_reports_expected_audio_per_selection_without_guessing_unknown_codecs() {
        let selection = |name: &str, tracks: serde_json::Value| {
            serde_json::from_value::<SelectedOutput>(json!({
                "media": {"id":"sample","filename":name,"ext":"mp4"},
                "tracks": tracks
            }))
            .unwrap()
        };
        let video = json!({"format_id":"video","vcodec":"avc1","acodec":"none"});
        let silent = selection("video-only.mp4", json!([video.clone()]));
        let merged = selection(
            "merged.mp4",
            json!([video, {"format_id":"hls-audio","vcodec":"none","protocol":"m3u8_native"}]),
        );
        let muxed = selection(
            "native.mp4",
            json!([{"format_id":"native","vcodec":"avc1","acodec":"mp4a.40.2"}]),
        );
        let unknown = selection(
            "unknown.mp4",
            json!([{"format_id":"unknown","width":1280,"height":720,"acodec":"unknown"}]),
        );
        let options = crate::smoke::options(Mode::Video);
        let result = summarize(
            "sample".into(),
            &options,
            &[silent, merged, muxed, unknown],
            None,
            false,
        );
        let result = serde_json::to_value(result).unwrap();
        assert_eq!(result["videoAudio"], json!(["silent", "merge", "source", "unknown"]));
        let files = result["files"].as_array().unwrap();
        for (file, expected) in files.iter().zip(["silent", "merge", "source", "unknown"]) {
            assert_eq!(file["videoAudio"], expected);
        }

        let mut pack = crate::smoke::options(Mode::Pack);
        pack.pack_audio = true;
        let silent = selection("video-only.mp4", json!([{"vcodec":"avc1","acodec":"none"}]));
        let result = summarize("sample".into(), &pack, &[silent], None, false);
        assert!(result.warning.unwrap().contains("需要音轨"));

        let audio = selection("audio.m4a", json!([{"vcodec":"none","acodec":"mp4a.40.2"}]));
        let audio_options = crate::smoke::options(Mode::Audio);
        let result = summarize("sample".into(), &audio_options, &[audio], None, false);
        assert!(serde_json::to_value(result).unwrap().get("videoAudio").is_none());
    }

    #[test]
    fn preview_distinguishes_direct_saves_from_processing_and_checks() {
        let media = |ext: &str, audio: Option<&str>, protocol: &str| {
            serde_json::from_value::<SelectedOutput>(json!({
                "media": {"id": "sample", "filename": format!("sample.{ext}"), "ext": ext,
                    "protocol": protocol, "format_id": "v", "vcodec": "avc1.640028", "acodec": audio},
                "tracks": []
            })).unwrap()
        };
        let mp4 = || media("mp4", Some("mp4a.40.2"), "https");
        let mut recipe = crate::smoke::options(Mode::Video);
        let plan = |recipe: &DownloadOptions, media, subtitles| {
            summarize("sample".into(), recipe, &[media], None, subtitles)
        };
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::Save]);
        assert_eq!(
            plan(&recipe, media("mp4", None, "m3u8_native"), false).processing,
            [Step::Stream]
        );
        recipe.container = "mkv".into();
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::Remux]);
        recipe.container = "webm".into();
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::VideoEncode]);
        recipe.container = "mov".into();
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::ProResCheck]);
        recipe.container = "mp4".into();
        recipe.edit_compatible_mp4 = true;
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::EditingCheck]);
        recipe.edit_compatible_mp4 = false;

        recipe.clips.push(crate::clips::ClipRange {
            start: 1.0,
            end: 2.0,
        });
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::PreciseClip]);
        recipe.fast_clip = true;
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::FastClip]);
        recipe.clips.clear();
        recipe.mode = Mode::Audio;
        recipe.audio_format = "m4a".into();
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::ExtractAudio]);
        recipe.audio_format = "mp3".into();
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::AudioEncode]);
        assert_eq!(
            plan(&recipe, media("mp4", None, "https"), false).processing,
            [Step::AudioCheck]
        );

        recipe.mode = Mode::Subs;
        recipe.transcribe_fallback = true;
        assert_eq!(plan(&recipe, mp4(), false).processing, [Step::Transcribe]);
        assert_eq!(plan(&recipe, mp4(), true).processing, [Step::Sidecars]);
    }

    #[test]
    fn audio_preview_distinguishes_aac_and_alac_in_the_same_m4a_container() {
        let mut recipe = crate::smoke::options(Mode::Audio);
        for (codec, target, step) in [
            (Some("alac"), "m4a", Step::AudioEncode),
            (Some("mp4a.40.2"), "m4a", Step::Save),
            (Some("aac"), "alac", Step::AudioEncode),
            (Some("alac"), "alac", Step::Save),
            (None, "m4a", Step::AudioCheck),
            (None, "alac", Step::AudioCheck),
        ] {
            let source = serde_json::from_value::<SelectedOutput>(json!({
                "media": {
                    "id": "sample", "filename": "sample.m4a", "ext": "m4a",
                    "protocol": "https", "format_id": "audio", "vcodec": "none", "acodec": codec
                },
                "tracks": []
            }))
            .unwrap();
            recipe.audio_format = target.into();
            let plan = summarize("sample".into(), &recipe, &[source], None, false);
            assert_eq!(plan.processing, [step], "{codec:?} to {target}");
            assert_eq!(plan.files[0].name, "sample.m4a");
        }
    }

    #[test]
    fn simulation_does_not_guess_live_or_uncertain_postprocessor_paths() {
        let single = |name, status| {
            serde_json::from_value::<SelectedOutput>(json!({
                "media": {
                    "id": "test", "filename": name, "ext": "mp4", "format_id": "a",
                    "filesize":1000, "live_status": status,
                },
                "tracks": []
            }))
            .unwrap()
        };
        let mut options = crate::smoke::options(Mode::Video);
        let outcome = summarize(
            "test".into(),
            &options,
            &[single("file.mp4", "is_live")],
            None,
            false,
        );
        assert!(outcome.files.is_empty());
        assert_eq!(outcome.source_size.source_bytes, None);
        let outcome = summarize(
            "test".into(),
            &options,
            &[single("../file.mp4", "not_live")],
            None,
            false,
        );
        assert!(outcome.files.is_empty());
        assert_eq!(outcome.source_size.source_bytes, Some(1000));

        options.mode = Mode::Audio;
        options.audio_format = "original".into();
        let outcome = summarize(
            "test".into(),
            &options,
            &[single("file.mp4", "not_live")],
            None,
            false,
        );
        assert!(outcome.files.is_empty());
        options.audio_format = "aac".into();
        let outcome = summarize(
            "test".into(),
            &options,
            &[single("file.mp4", "not_live")],
            None,
            false,
        );
        assert_eq!(outcome.files[0].name, "file.aac");
    }
}
