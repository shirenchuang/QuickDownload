use crate::{
    archive::{self, WorkerArchive},
    clips::{self, ClipOutput},
    connection::{Connection, PreparedConnection},
    diagnostics::DiagnosticEvent,
    editing_video,
    live_recording::{self, LiveRecording},
    model::{
        audio_preference::{Fallback as AudioFallback, UNAVAILABLE as AUDIO_PREFERENCE_UNAVAILABLE},
        bilibili_favorites_id, is_bilibili_favorites_page, iso_date_from_timestamp, valid_iso_date,
        source_subtitles,
        video_picture, web_url, Analysis, DownloadOptions,
        DownloadStep, Format, MediaAvailability, MediaItem, Mode, QualityBasis, Settings, Subtitle, SubtitleChoice,
        SubtitleSelection, Task, MAX_SAFE_JSON_INTEGER, VIDEO_AND_AUDIO_UNAVAILABLE,
        VIDEO_CODEC_UNAVAILABLE,
    },
    original_media::{self, VIDEO_CONTAINER},
    playlist::{
        LinkAnalysis, LinkFailure, PlaylistPage, PlaylistPageInfo, PlaylistRange,
        PlaylistSelection, PlaylistSelectionResult, PAGE_SIZE,
    },
    queue::{Queue, SiteProbeResult, SiteRequestError},
    site_limits,
    size_limits::{SizeLimits, SizeResult, SizeScope},
    subscriptions::{SubscriptionScan, SubscriptionScanEnd},
    transcription,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::{Child, Command},
    sync::{mpsc, watch, OwnedRwLockReadGuard, RwLock},
};

pub(crate) mod cache;
mod douyin;
pub(crate) mod extractor_catalog;
mod hls_sections;
mod simulation;
pub(crate) use simulation::{describe_saved_track, PlannedTrack as SourceTrackDescription};
mod transfer_progress;
mod video_quality;
pub(crate) mod wechat_channels;
pub use hls_sections::Section as HlsSection;
pub use simulation::SimulationReport;
#[cfg(test)]
mod audio_preference_tests;
#[cfg(test)]
mod audio_tracks_tests;
#[cfg(test)]
mod hls_sections_tests;
#[cfg(test)]
mod hls_transfer_tests;
#[cfg(all(test, unix))]
mod replay_chat_tests;

pub(crate) const INPUT_LIMIT: usize = 100;
const PROBE_TIMEOUT: Duration = Duration::from_secs(115);
const BILIBILI_SOURCE: &str = "哔哩哔哩";
const UNTITLED_MEDIA: &str = "未命名媒体";
const BILIBILI_SEARCH_TITLE_LIMIT: usize = 4;
const BILIBILI_SEARCH_TITLE_TIMEOUT: Duration = Duration::from_secs(6);
const CROSS_SOURCE_SEARCH_LIMIT: u32 = 30;

#[derive(Clone, Copy)]
struct SearchProvider {
    id: &'static str,
    extractor: &'static str,
    label: &'static str,
    site: &'static str,
}

const SEARCH_PROVIDERS: [SearchProvider; 3] = [
    SearchProvider {
        id: "youtube",
        extractor: "ytsearch",
        label: "YouTube",
        site: "youtube.com",
    },
    SearchProvider {
        id: "bilibili",
        extractor: "bilisearch",
        label: BILIBILI_SOURCE,
        site: "bilibili.com",
    },
    SearchProvider {
        id: "soundcloud",
        extractor: "scsearch",
        label: "SoundCloud",
        site: "soundcloud.com",
    },
];

#[derive(Serialize)]
pub struct SearchResult {
    pub items: Vec<MediaItem>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<SearchSourceReport>,
}

#[derive(Serialize)]
pub struct SearchSourceReport {
    pub id: &'static str,
    pub label: &'static str,
    pub count: usize,
    pub duplicates: usize,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(rename = "rateLimitedUntil", skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
}

struct SearchAttempt {
    result: Result<Analysis, String>,
    until: Option<u64>,
}

fn merge_search_results(
    responses: impl IntoIterator<Item = (SearchProvider, SearchAttempt)>,
) -> SearchResult {
    let mut seen = BTreeSet::new();
    let mut items = Vec::new();
    let mut sources = Vec::new();
    let mut merged_warnings = Vec::new();
    for (provider, attempt) in responses {
        let (count, duplicates, warnings, error) = match attempt.result {
            Ok(result) => {
                let candidates = result.items.len();
                let before = items.len();
                items.extend(
                    result
                        .items
                        .into_iter()
                        .filter(|item| seen.insert(item.identity())),
                );
                let count = items.len() - before;
                (count, candidates - count, result.warnings, None)
            }
            Err(error) => (0, 0, Vec::new(), Some(error)),
        };
        merged_warnings.extend(error.iter().chain(&warnings).map(|warning| {
            if warning.starts_with(provider.label) {
                warning.clone()
            } else {
                format!("{} · {warning}", provider.label)
            }
        }));
        sources.push(SearchSourceReport {
            id: provider.id,
            label: provider.label,
            count,
            duplicates,
            warnings,
            error,
            rate_limited_until: attempt.until,
        });
    }
    SearchResult {
        items,
        warnings: merged_warnings,
        sources,
    }
}

enum Probe {
    Playlist(String),
    Media(Option<u32>),
    SubtitleMetadata(Option<u32>),
    HlsSections(Option<u32>),
}

struct SubtitleProbe {
    tracks: Vec<Subtitle>,
    rate_limited: bool,
    source_matches: bool,
}

struct Probed {
    document: Value,
    warning: Option<String>,
    rate_limited: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaDetailsReport {
    pub items: Vec<MediaItem>,
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rate_limited: Vec<MediaDetailWait>,
}

#[derive(Serialize)]
pub struct MediaDetailWait {
    pub key: String,
    pub until: u64,
}

#[derive(Clone)]
pub struct Tools {
    resource_dir: PathBuf,
    yt_dlp: Option<PathBuf>,
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
    deno: Option<PathBuf>,
    aria2c: Option<PathBuf>,
    bundled_aria2c: Option<PathBuf>,
    bundled_caption_font: Option<PathBuf>,
    cache: PathBuf,
    cache_access: Arc<RwLock<()>>,
    pub(crate) video_passwords: Arc<crate::video_password::Passwords>,
    douyin: douyin::GuestPlayback,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    yt_dlp: bool,
    ffmpeg: bool,
    ffprobe: bool,
    deno: bool,
    aria2_available: bool,
    aria2_path: Option<PathBuf>,
    aria2_source: Option<Aria2Source>,
    aria2_package: Option<crate::http_accelerator::InstallPackage>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum Aria2Source {
    Bundled,
    Downloaded,
    System,
    Custom,
}

#[derive(Debug)]
pub enum Update {
    Started,
    Diagnostic(DiagnosticEvent),
    SourceFragmentsSkipped(bool),
    NetworkFailure(crate::network_retry::Reason),
    Transfer {
        progress: Option<f64>,
        speed: Option<f64>,
        eta: Option<f64>,
        step: Option<DownloadStep>,
    },
    Processing,
    MergingTracks,
    Recording(f64),
    LiveCheckAt(Option<u64>),
}

pub enum DownloadOutcome {
    Published(DownloadArtifacts),
    Staged,
    Archived,
    Filtered(crate::selection::Rejection),
    Limited {
        result: SizeResult,
        artifacts: Option<DownloadArtifacts>,
    },
}

pub struct DownloadArtifacts {
    pub entries: Vec<String>,
    pub media_files: Vec<String>,
    pub subtitle_files: Vec<String>,
    pub audio_files: Vec<String>,
    pub publication_time: Option<crate::file_times::PublicationTime>,
    pub media_issues: Vec<crate::media_fixup::Issue>,
    pub(crate) missing_attachments: Vec<crate::model::MissingAttachment>,
    pub(crate) missing_subtitle_tracks: Vec<crate::model::MissingSubtitleTrack>,
    pub(crate) video_audio: BTreeMap<String, crate::saved_video_audio::Check>,
}

impl DownloadOutcome {
    pub fn artifacts(&self) -> Option<&DownloadArtifacts> {
        match self {
            Self::Published(artifacts) => Some(artifacts),
            Self::Limited { artifacts, .. } => artifacts.as_ref(),
            Self::Archived | Self::Filtered(_) | Self::Staged => None,
        }
    }
}

impl Tools {
    pub fn discover(resource_dir: &Path, cache: PathBuf) -> Self {
        let mut directories = vec![resource_dir.join("tools")];
        #[cfg(all(debug_assertions, not(test)))]
        directories.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("bundled"));
        let bundled_directories = directories.len();
        if let Some(path) = std::env::var_os("PATH") {
            directories.extend(std::env::split_paths(&path));
        }
        #[cfg(target_os = "macos")]
        directories.extend(
            ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"]
                .into_iter()
                .map(PathBuf::from),
        );
        let find = |name: &str| {
            let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
            directories
                .iter()
                .map(|dir| dir.join(&name))
                .find(|path| path.is_file())
        };

        let nested_executable = format!("yt-dlp{}", std::env::consts::EXE_SUFFIX);
        let yt_dlp = cache
            .parent()
            .and_then(crate::engine_update::active_runtime)
            .or_else(|| {
                directories
                    .iter()
                    .take(bundled_directories)
                    .map(|directory| directory.join("yt-dlp-runtime").join(&nested_executable))
                    .find(|path| path.is_file())
            })
            .or_else(|| find("yt-dlp"));
        let video_passwords = Arc::new(crate::video_password::Passwords::new(
            cache.parent().unwrap_or(&cache),
        ));
        Self {
            resource_dir: resource_dir.to_path_buf(),
            yt_dlp,
            ffmpeg: find("ffmpeg"),
            ffprobe: find("ffprobe"),
            deno: find("deno"),
            aria2c: find("aria2c"),
            bundled_aria2c: directories
                .iter()
                .take(bundled_directories)
                .map(|directory| {
                    directory
                        .join("aria2-runtime")
                        .join(format!("aria2c{}", std::env::consts::EXE_SUFFIX))
                })
                .find(|path| path.is_file()),
            bundled_caption_font: directories
                .iter()
                .take(bundled_directories)
                .map(|directory| {
                    directory
                        .join("caption-fonts")
                        .join("NotoSansCJKsc-Regular.otf")
                })
                .find(|path| path.is_file()),
            cache,
            cache_access: Arc::new(RwLock::new(())),
            video_passwords,
            douyin: douyin::GuestPlayback::discover(),
        }
    }

    pub fn refreshed(&self) -> Self {
        Self {
            douyin: self.douyin.clone(),
            cache_access: self.cache_access.clone(),
            video_passwords: self.video_passwords.clone(),
            ..Self::discover(&self.resource_dir, self.cache.clone())
        }
    }

    pub fn yt_dlp_path(&self) -> Option<&Path> {
        self.yt_dlp.as_deref()
    }

    pub(crate) fn data_dir(&self) -> &Path {
        self.cache.parent().unwrap_or(&self.cache)
    }

    fn aria2_path(&self) -> Option<PathBuf> {
        crate::http_accelerator::resolve(
            self.data_dir(),
            self.bundled_aria2c.as_deref().or(self.aria2c.as_deref()),
        )
    }

    pub(crate) fn ffprobe_path(&self) -> Option<&Path> {
        self.ffprobe.as_deref()
    }

    pub(crate) fn bundled_caption_font(&self) -> Option<&Path> {
        self.bundled_caption_font.as_deref()
    }

    pub(crate) fn ffmpeg_tools(&self) -> Result<(&Path, &Path), String> {
        self.ffmpeg
            .as_deref()
            .zip(self.ffprobe.as_deref())
            .ok_or_else(|| "当前操作需要 FFmpeg 与 ffprobe，请在设置中检查下载组件。".into())
    }

    pub fn status(&self) -> ToolStatus {
        let aria2_path = crate::http_accelerator::local_selection(self.data_dir());
        let aria2_source = self.aria2_path().map(|active| {
            if aria2_path.as_ref() == Some(&active) {
                Aria2Source::Custom
            } else if self.bundled_aria2c.as_ref() == Some(&active) {
                Aria2Source::Bundled
            } else if crate::http_accelerator::installed(self.data_dir()).as_ref() == Some(&active)
            {
                Aria2Source::Downloaded
            } else {
                Aria2Source::System
            }
        });
        ToolStatus {
            yt_dlp: self.yt_dlp.is_some(),
            ffmpeg: self.ffmpeg.is_some(),
            ffprobe: self.ffprobe.is_some(),
            deno: self.deno.is_some(),
            aria2_available: aria2_source.is_some(),
            aria2_path,
            aria2_source,
            aria2_package: crate::http_accelerator::InstallPackage::available(),
        }
    }

    pub fn command_line_reference(&self) -> Result<String, String> {
        let executable = self
            .yt_dlp
            .as_ref()
            .ok_or("未找到 yt-dlp，请先准备下载组件")?
            .to_string_lossy();
        #[cfg(windows)]
        let command = format!("& '{}' --help", executable.replace('\'', "''"));
        #[cfg(not(windows))]
        let command = format!("'{}' --help", executable.replace('\'', "'\\''"));
        Ok(command)
    }

    async fn apply_video_password(
        &self,
        url: &str,
        connection: &mut PreparedConnection,
    ) -> Result<(), String> {
        let passwords = self.video_passwords.clone();
        let url = url.to_owned();
        connection.video_password = tokio::task::spawn_blocking(move || passwords.get(&url))
            .await
            .map_err(|_| crate::video_password::REQUIRED)??;
        Ok(())
    }

    async fn command(
        &self,
        connection: &PreparedConnection,
    ) -> Result<(Command, Option<OwnedRwLockReadGuard<()>>), String> {
        let executable = self
            .yt_dlp
            .as_deref()
            .ok_or("未找到 yt-dlp，请在设置中检查下载组件")?;
        let mut command = Command::new(executable);
        command.args([
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-colors",
            "--encoding",
            "utf-8",
        ]);
        let cache = if connection.uses_cache() {
            let lease = self.cache_access.clone().read_owned().await;
            command.arg("--cache-dir").arg(&self.cache);
            Some(lease)
        } else {
            command.arg("--no-cache-dir");
            None
        };
        command.args(connection.args());
        if let Some(ffmpeg) = &self.ffmpeg {
            command.arg("--ffmpeg-location").arg(ffmpeg);
        }
        if let Some(deno) = &self.deno {
            let mut runtime = OsString::from("deno:");
            runtime.push(deno);
            command.arg("--js-runtimes").arg(runtime);
        }
        command.stdin(Stdio::null()).kill_on_drop(true);
        if let Some(password) = &connection.video_password {
            crate::video_password::configure(&mut command, password)?;
        }
        #[cfg(unix)]
        command.process_group(0);
        #[cfg(windows)]
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        Ok((command, cache))
    }

    async fn probe(
        &self,
        url: &str,
        kind: Probe,
        connection: &Connection,
    ) -> Result<Probed, String> {
        self.probe_with_retry(url, kind, connection, None).await
    }

    async fn probe_with_retry(
        &self,
        url: &str,
        kind: Probe,
        connection: &Connection,
        retry: Option<crate::connection::ExtractorRetry>,
    ) -> Result<Probed, String> {
        if !matches!(kind, Probe::HlsSections(_) | Probe::SubtitleMetadata(_)) {
            if let Some(document) = wechat_channels::resolve(url, connection).await? {
                return Ok(Probed {
                    document,
                    warning: None,
                    rate_limited: false,
                });
            }
            if let Some(document) = self.douyin.resolve(url, connection).await {
                return Ok(Probed {
                    document,
                    warning: None,
                    rate_limited: false,
                });
            }
        }
        let site = site_limits::site_for_url(url).or_else(|| {
            SEARCH_PROVIDERS
                .iter()
                .find(|provider| url.starts_with(provider.extractor))
                .map(|provider| provider.site.to_owned())
        });
        let mut connection = match retry {
            Some(retry) => connection.prepare_for_download(
                &crate::connection::DownloadTransfer {
                    extractor_retry: Some(retry),
                    ..Default::default()
                },
                site.as_deref(),
            )?,
            None => connection.prepare(site.as_deref())?,
        };
        self.apply_video_password(url, &mut connection).await?;
        let (mut command, _cache) = self.command(&connection).await?;
        command.args(["--dump-single-json", "--skip-download"]);
        match &kind {
            Probe::Playlist(items) => {
                command.args([
                    "--yes-playlist",
                    "--flat-playlist",
                    "--playlist-items",
                    items,
                    "--ignore-no-formats-error",
                ]);
            }
            Probe::Media(playlist_index) | Probe::HlsSections(playlist_index)
            | Probe::SubtitleMetadata(playlist_index) => {
                set_media_target(&mut command, *playlist_index);
            }
        }
        if matches!(kind, Probe::SubtitleMetadata(_)) {
            // Some extractors only expose captions when requested. The probe saves no tracks.
            command.args(["--simulate", "--write-subs", "--write-auto-subs", "--sub-langs", "^$"]);
        }
        if matches!(kind, Probe::HlsSections(_)) {
            command.args(["--hls-split-discontinuity", "--no-check-formats"]);
        }
        let output = tokio::time::timeout(PROBE_TIMEOUT, command.args(["--", url]).output())
            .await
            .map_err(|_| "解析超时，请检查网络后重试".to_owned())?
            .map_err(|error| format!("无法启动 yt-dlp。{error}"))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut result = parse_probe_output(
            url,
            &kind,
            output.status.success(),
            &output.stdout,
            &stderr,
            &connection,
        )?;
        if matches!(kind, Probe::SubtitleMetadata(_)) && !result.rate_limited
            && stderr.contains("Subtitles are only available when logged in")
        {
            return Err("网站要求登录后才能检查来源字幕。请设置此网站的登录状态。".into());
        }
        if connection.video_password.is_some() && result.document["entries"].is_null() {
            // The password remains scoped to the link the user authorized even if an
            // extractor reports a different canonical URL.
            result.document["webpage_url"] = Value::String(url.to_owned());
        }
        Ok(result)
    }

    async fn set_download_input(
        &self,
        command: &mut Command,
        item: &MediaItem,
        connection: &Connection,
    ) -> Result<Option<tempfile::NamedTempFile>, String> {
        if let Some(document) = wechat_channels::resolve(&item.url, connection).await? {
            return load_media_document(command, &document, wechat_channels::SOURCE).map(Some);
        }
        self.douyin.set_target(command, item, connection).await
    }

    pub async fn hls_sections(
        &self,
        item: MediaItem,
        connection: &Connection,
    ) -> Result<Vec<HlsSection>, String> {
        let url = web_url(&item.url).ok_or("媒体链接无效")?;
        let result = self
            .probe(
                url.as_str(),
                Probe::HlsSections(item.playlist_index),
                connection,
            )
            .await?;
        if result.rate_limited {
            return Err(throttled_probe_hint(url.as_str()).into());
        }
        hls_sections::from_probe(&result.document)
    }

    pub async fn source_covers(
        &self,
        item: &MediaItem,
        connection: &Connection,
    ) -> Result<Vec<crate::source_cover::SourceCover>, String> {
        let document = self.probe_cover_source(item, connection).await?;
        Ok(crate::source_cover::list(&document))
    }

    pub async fn refresh_source_cover_urls(
        &self,
        item: &MediaItem,
        connection: &Connection,
    ) -> Result<Vec<String>, String> {
        let document = self.probe_cover_source(item, connection).await?;
        Ok(crate::cover_preview::media_candidates(
            document["entries"]
                .as_array()
                .and_then(|entries| entries.iter().find(|entry| entry.is_object()))
                .unwrap_or(&document),
        ))
    }

    async fn probe_cover_source(
        &self,
        item: &MediaItem,
        connection: &Connection,
    ) -> Result<Value, String> {
        let url = web_url(&item.url).ok_or("媒体链接无效")?;
        let result = self
            .probe(url.as_str(), Probe::Media(item.playlist_index), connection)
            .await?;
        if result.rate_limited {
            return Err(throttled_probe_hint(url.as_str()).into());
        }
        Ok(result.document)
    }

    pub(crate) async fn source_subtitle_preview(
        &self,
        item: &MediaItem,
        choice: &SubtitleChoice,
        connection: &Connection,
    ) -> Result<crate::output_inventory::Review, String> {
        const PREVIEW_FORMATS: &[&str] = &["vtt", "srt", "ass", "ssa", "lrc"];
        let url = web_url(&item.url).ok_or("媒体链接无效。")?;
        let track = item
            .subtitles
            .iter()
            .find(|track| {
                track.id == choice.id && track.automatic == choice.automatic && track.id != "live_chat"
            })
            .ok_or("这条字幕已不可选，请重新解析作品。")?;
        if !track.formats.is_empty()
            && !track
                .formats
                .iter()
                .any(|format| PREVIEW_FORMATS.contains(&format.as_str()))
        {
            return Err("来源目前未提供可预览的文字字幕格式。".into());
        }
        let directory = tempfile::tempdir().map_err(|_| "无法创建字幕预览的临时目录。")?;
        let site = site_limits::site_for_url(url.as_str());
        let mut connection = connection.prepare(site.as_deref())?;
        self.apply_video_password(url.as_str(), &mut connection).await?;
        let (mut command, _cache) = self.command(&connection).await?;
        let formats: Vec<_> = PREVIEW_FORMATS.iter().map(|format| (*format).into()).collect();
        command
            .args([
                "--skip-download",
                "--ignore-no-formats-error",
                "--no-progress",
                "--paths",
            ])
            .arg(directory.path())
            .args(["--output", "caption.%(ext)s"])
            .args(subtitle_arguments(
                &[track],
                false,
                crate::subtitle_formats::ORIGINAL,
                &formats,
                false,
                false,
                true,
            )?);
        set_media_target(&mut command, item.playlist_index);
        let output = tokio::time::timeout(PROBE_TIMEOUT, command.args(["--", url.as_str()]).output())
            .await
            .map_err(|_| "读取字幕超时，请检查网络后重试。")?
            .map_err(|_| "无法启动字幕读取，请检查下载组件。")?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if component_messages(&stderr).any(|message| probe_http_status(message) == Some(429)) {
            return Err(throttled_probe_hint(url.as_str()).into());
        }
        if !output.status.success() {
            let hint = component_messages(&stderr)
                .find_map(|message| connection.netrc_parse_hint(message))
                .or_else(|| probe_site_hint(url.as_str(), &stderr, None));
            return Err(hint.unwrap_or("无法读取这条来源字幕，请在网站上确认字幕可用。").into());
        }
        let mut captions = fs::read_dir(directory.path())
            .map_err(|_| "无法读取临时字幕。")?
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| PREVIEW_FORMATS.contains(&extension))
            });
        let path = captions
            .next()
            .filter(|_| captions.next().is_none())
            .ok_or("来源没有返回这条可预览的字幕，请重新解析后再试。")?;
        crate::output_inventory::subtitle_preview(&path)
    }

    #[cfg(test)]
    pub async fn analyze(
        &self,
        urls: Vec<String>,
        connection: &Connection,
    ) -> Result<Analysis, String> {
        self.analyze_inputs(urls, None, connection, true, None)
            .await
            .map(|mut output| {
                output.result.warnings.extend(
                    output.failures.into_iter().map(|failure| {
                        format!("第 {} 条链接。{}", failure.position, failure.message)
                    }),
                );
                output.result
            })
    }

    pub async fn analyze_links(
        &self,
        urls: Vec<String>,
        positions: Option<Vec<usize>>,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> Result<LinkAnalysis, String> {
        self.analyze_inputs(urls, positions, connection, false, queue)
            .await
    }

    async fn analyze_inputs(
        &self,
        urls: Vec<String>,
        positions: Option<Vec<usize>>,
        connection: &Connection,
        limit_to_first_page: bool,
        queue: Option<&Queue>,
    ) -> Result<LinkAnalysis, String> {
        if urls.is_empty() || urls.len() > INPUT_LIMIT {
            return Err(format!("一次可解析 1 到 {INPUT_LIMIT} 条链接"));
        }
        if positions.as_ref().is_some_and(|positions| {
            positions.len() != urls.len()
                || positions
                    .iter()
                    .any(|position| !(1..=INPUT_LIMIT).contains(position))
                || positions.windows(2).any(|pair| pair[0] >= pair[1])
        }) {
            return Err("重试链接编号无效。".into());
        }
        if self.yt_dlp.is_none() {
            return Err("未找到 yt-dlp，请在设置中检查下载组件".into());
        }
        connection.validate()?;
        let mut items = Vec::new();
        let mut warnings = Vec::new();
        let mut seen = BTreeMap::new();
        let mut playlists = Vec::new();
        let mut failures = Vec::new();
        let mut item_positions = Vec::new();
        let mut playlist_positions = Vec::new();
        for (offset, chunk) in urls.chunks(4).enumerate() {
            let mut probes = tokio::task::JoinSet::new();
            let mut groups: Vec<Vec<(usize, String)>> = Vec::new();
            let mut sites = BTreeMap::new();
            for (idx, value) in chunk.iter().enumerate() {
                let index = offset * 4 + idx;
                let position = positions
                    .as_ref()
                    .map_or(index + 1, |positions| positions[index]);
                let group = queue
                    .and_then(|_| site_limits::site_for_url(value))
                    .map_or(groups.len(), |site| {
                        *sites.entry(site).or_insert(groups.len())
                    });
                if group == groups.len() {
                    groups.push(Vec::new());
                }
                groups[group].push((position, value.clone()));
            }
            for group in groups {
                let tools = self.clone();
                let connection = connection.clone();
                let queue = queue.cloned();
                probes.spawn(async move {
                    let mut results = Vec::with_capacity(group.len());
                    for (position, input) in group {
                        let result = tools
                            .probe_link(&input, position, &connection, queue.as_ref())
                            .await;
                        results.push((position, input, result));
                    }
                    results
                });
            }
            let mut results = Vec::new();
            while let Some(result) = probes.join_next().await {
                results.extend(result.map_err(|error| format!("解析任务中断。{error}"))?);
            }
            results.sort_by_key(|(position, _, _)| *position);
            for (position, input, result) in results {
                let (probed, rate_limited_until) = match result {
                    Ok(probed) => probed,
                    Err(failure) => {
                        failures.push(failure);
                        continue;
                    }
                };
                if let Some(mut page) = playlist_from_json(
                    &probed.document,
                    &input,
                    PlaylistRange::FIRST,
                    probed.warning.is_some() || probed.rate_limited,
                ) {
                    page.playlist.rate_limited_until = rate_limited_until;
                    if !limit_to_first_page {
                        page.playlist.members = page
                            .result
                            .items
                            .iter()
                            .filter_map(|item| Some((item.source_index?, item.identity())))
                            .collect();
                    }
                    if limit_to_first_page && page.playlist.next_start.is_some() {
                        warnings.push(format!("第 {position} 条列表链接已检查前 {PAGE_SIZE} 项"));
                    }
                    for item in page.result.items {
                        if add_analysis_item(&mut items, &mut seen, item) {
                            item_positions.push(position);
                        }
                    }
                    warnings.extend(
                        page.result
                            .warnings
                            .into_iter()
                            .map(|warning| format!("第 {position} 条链接。{warning}")),
                    );
                    if !playlists
                        .iter()
                        .any(|row: &PlaylistPageInfo| row.source_url == page.playlist.source_url)
                    {
                        playlists.push(page.playlist);
                        playlist_positions.push(position);
                    }
                } else if let Some(item) = media_from_json(&probed.document, Some(&input), None) {
                    if add_analysis_item(&mut items, &mut seen, item) {
                        item_positions.push(position);
                    }
                }
                if let Some(warning) = probed.warning {
                    warnings.push(format!("第 {position} 条链接。{warning}"));
                }
                if limit_to_first_page && items.len() >= PAGE_SIZE as usize {
                    if items.len() > PAGE_SIZE as usize || position < urls.len() {
                        warnings.push(format!("本次解析只保留前 {PAGE_SIZE} 项"));
                    }
                    items.truncate(PAGE_SIZE as usize);
                    item_positions.truncate(PAGE_SIZE as usize);
                    return Ok(LinkAnalysis {
                        result: Analysis { items, warnings },
                        playlists,
                        failures,
                        item_positions,
                        playlist_positions,
                    });
                }
            }
        }
        if items.is_empty() && warnings.is_empty() && failures.is_empty() {
            warnings.push("没有找到可下载的媒体条目".into());
        }
        Ok(LinkAnalysis {
            result: Analysis { items, warnings },
            playlists,
            failures,
            item_positions,
            playlist_positions,
        })
    }

    async fn probe_link(
        &self,
        input: &str,
        position: usize,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> Result<(Probed, Option<u64>), LinkFailure> {
        let parsed = web_url(input)
            .ok_or_else(|| LinkFailure::new(position, "请提供有效的 http 或 https 链接", None))?;
        let failure = |message: String, until| {
            let mut failure = LinkFailure::new(position, message, until);
            if url::Url::parse(input.trim()).is_ok_and(|original| original != parsed) {
                failure.resolved_url = Some(parsed.to_string());
            }
            failure
        };
        if is_bilibili_favorites_page(&parsed) && bilibili_favorites_id(&parsed).is_none() {
            return Err(failure(
                "请在哔哩哔哩打开一个具体的收藏夹，再复制该收藏夹的链接。".into(),
                None,
            ));
        }
        let permit = queue
            .zip(site_limits::site_for_url(parsed.as_str()))
            .map(|(queue, site)| queue.begin_site_probe(site))
            .transpose()
            .map_err(|wait| {
                let message = if wait.until.is_some() && is_youtube_probe(parsed.as_str()) {
                    YOUTUBE_PROBE_THROTTLED
                } else {
                    wait.message
                };
                let mut error = failure(message.into(), wait.until);
                error.site_probe_deferred = true;
                error
            })?;
        let mut result = self
            .probe(
                parsed.as_str(),
                Probe::Playlist(PlaylistRange::FIRST.argument()),
                connection,
            )
            .await;
        let until = if let Some(permit) = permit {
            let outcome = match &result {
                Ok(probed) if probed.rate_limited => SiteProbeResult::Limited,
                Err(message) if probe_http_status(message) == Some(429) => SiteProbeResult::Limited,
                Ok(probed) if probed.warning.is_none() => SiteProbeResult::Accepted,
                _ => SiteProbeResult::Inconclusive,
            };
            permit
                .complete(outcome)
                .map_err(|error| failure(error, None))?
        } else {
            None
        };
        if let Ok(probed) = &mut result {
            if probed.rate_limited && probed.warning.is_none() && queue.is_some() {
                probed.warning = Some(throttled_probe_hint(input).into());
            }
        }
        result
            .map(|probed| (probed, until))
            .map_err(|error| failure(error, until))
    }

    pub async fn analyze_playlist_page(
        &self,
        url: &str,
        range: PlaylistRange,
        connection: &Connection,
    ) -> Result<PlaylistPage, String> {
        let url = web_url(url).ok_or("请提供有效的播放列表链接")?;
        let result = self
            .probe(url.as_str(), Probe::Playlist(range.argument()), connection)
            .await?;
        let mut page = playlist_from_json(
            &result.document,
            url.as_str(),
            range,
            result.warning.is_some() || result.rate_limited,
        )
        .ok_or("这个链接目前只返回单条媒体，无法按编号加载")?;
        page.result.warnings.extend(result.warning.or_else(|| {
            result
                .rate_limited
                .then(|| throttled_probe_hint(url.as_str()).into())
        }));
        Ok(page)
    }

    pub async fn analyze_playlist_selection(
        &self,
        url: &str,
        selection: PlaylistSelection,
        connection: &Connection,
    ) -> Result<PlaylistSelectionResult, String> {
        let url = web_url(url).ok_or("请提供有效的播放列表链接")?;
        let result = self
            .probe(
                url.as_str(),
                Probe::Playlist(selection.argument()),
                connection,
            )
            .await?;
        let mut selected =
            playlist_selection_from_json(&result.document, url.as_str(), &selection)?
                .ok_or("这个链接目前只返回单条媒体，无法按编号加载")?;
        selected.result.warnings.extend(result.warning.or_else(|| {
            result
                .rate_limited
                .then(|| throttled_probe_hint(url.as_str()).into())
        }));
        Ok(selected)
    }

    pub(crate) async fn scan_subscription(
        &self,
        url: &str,
        limit: u32,
        stop_after_known: Option<(u32, &HashSet<String>)>,
        connection: &Connection,
    ) -> Result<SubscriptionScan, String> {
        let mut start = 1;
        let mut page_size =
            stop_after_known.map_or(PAGE_SIZE, |(count, _)| count.clamp(10, PAGE_SIZE));
        let mut analysis = Analysis {
            items: Vec::new(),
            warnings: Vec::new(),
        };
        let mut total = None;
        let mut incomplete = false;
        let mut consecutive = 0;
        let mut seen_in_check = HashSet::new();
        let mut last_date: Option<String> = None;
        let mut stop_after_known = stop_after_known;
        let end = loop {
            let range = PlaylistRange::new(start, (start + page_size - 1).min(limit))?;
            let response = self
                .probe(url, Probe::Playlist(range.argument()), connection)
                .await?;
            if response.rate_limited {
                return Err(throttled_probe_hint(url).into());
            }
            let Some(page) = playlist_from_json(&response.document, url, range, false) else {
                if start != 1 {
                    return Err("来源未能继续返回播放列表".into());
                }
                return Ok(SubscriptionScan::new(
                    Analysis {
                        items: media_from_json(&response.document, Some(url), None)
                            .into_iter()
                            .collect(),
                        warnings: response.warning.into_iter().collect(),
                    },
                    SubscriptionScanEnd::SourceEnd,
                ));
            };
            if let Some(warning) = response.warning {
                return Err(warning);
            }
            let expected = page
                .playlist
                .end
                .checked_sub(start)
                .map_or(0, |span| span + 1);
            let ordered_positions = page
                .result
                .items
                .iter()
                .enumerate()
                .all(|(offset, item)| item.source_index == Some(start + offset as u32));
            if !page.result.warnings.is_empty()
                || page.result.items.len() != expected as usize
                || !ordered_positions
                || total
                    .zip(page.playlist.total)
                    .is_some_and(|(before, current)| before != current)
            {
                incomplete = true;
                stop_after_known = None;
            }
            total = total.or(page.playlist.total);
            if let Some((_, known)) = stop_after_known {
                for item in &page.result.items {
                    let identity = item.identity();
                    let date = item.published_on.as_deref();
                    let date_out_of_order = last_date
                        .as_deref()
                        .zip(date)
                        .is_some_and(|(previous, current)| current > previous);
                    if item.playlist_index.is_some()
                        || web_url(&item.url)
                            .as_ref()
                            .and_then(bilibili_part_number)
                            .is_some()
                        || date_out_of_order
                        || !seen_in_check.insert(identity.clone())
                    {
                        stop_after_known = None;
                        break;
                    }
                    if let Some(date) = date {
                        last_date = Some(date.to_owned());
                    }
                    consecutive =
                        if known.contains(&crate::subscriptions::checked_item_key(&identity)) {
                            consecutive + 1
                        } else {
                            0
                        };
                }
            }
            analysis.items.extend(page.result.items);
            analysis.warnings.extend(page.result.warnings);
            let Some(next) = page.playlist.next_start else {
                break SubscriptionScanEnd::SourceEnd;
            };
            if next > limit {
                break SubscriptionScanEnd::ScanLimit;
            }
            // Inspect every fetched row. A later unseen row in the same window
            // resets the streak even when earlier rows already met the threshold.
            if stop_after_known.is_some_and(|(count, _)| consecutive >= count) {
                break SubscriptionScanEnd::KnownStreak { count: consecutive };
            }
            start = next;
            page_size = if stop_after_known.is_some() {
                (page_size * 2).min(PAGE_SIZE)
            } else {
                PAGE_SIZE
            };
        };
        let end = if incomplete {
            if analysis.warnings.is_empty() {
                analysis
                    .warnings
                    .push("来源列表在扫描时发生变化，下次检查时会重新扫描".into());
            }
            SubscriptionScanEnd::Incomplete
        } else {
            end
        };
        Ok(SubscriptionScan::new(analysis, end))
    }

    pub async fn complete_subscription_metadata(
        &self,
        item: MediaItem,
        connection: &Connection,
        subtitle_filter: Option<&source_subtitles::Rule>,
    ) -> Result<MediaItem, String> {
        let kind = if subtitle_filter.is_some() {
            Probe::SubtitleMetadata(item.playlist_index)
        } else {
            Probe::Media(item.playlist_index)
        };
        let result = self
            .probe(&item.url, kind, connection)
            .await?;
        if result.rate_limited {
            return Err(throttled_probe_hint(&item.url).into());
        }
        let entry = match result.document["entries"].as_array() {
            Some(entries) => entries
                .iter()
                .find(|entry| entry.is_object())
                .ok_or("条目暂时无法解析")?,
            None => &result.document,
        };
        let bilibili_part = item.is_flat
            && item.source == BILIBILI_SOURCE
            && web_url(&item.url)
                .as_ref()
                .and_then(bilibili_part_number)
                .is_some();
        let placeholder = item.title == UNTITLED_MEDIA
            || (item.source == BILIBILI_SOURCE && item.title.starts_with("哔哩哔哩 · "));
        let prior_orientation = item.video_orientation();
        let mut full = media_with_url(
            entry,
            item.url,
            Some(&item.source),
            false,
            item.playlist_index,
        );
        full.source_subtitle_match = subtitle_filter.map(|rule| rule.matches(entry));
        let previously_broadcasting = matches!(
            item.live_status.as_deref(),
            Some("is_upcoming" | "is_live" | "post_live")
        );
        if full.title == UNTITLED_MEDIA
            || (!placeholder && !bilibili_part && !previously_broadcasting)
        {
            full.title = item.title;
        }
        full.author = item.author.or(full.author);
        let mut thumbnails = crate::cover_preview::thumbnail_candidates(
            full.thumbnail
                .iter()
                .chain(&full.thumbnail_alternatives)
                .chain(item.thumbnail.iter())
                .chain(&item.thumbnail_alternatives)
                .map(String::as_str),
        )
        .into_iter();
        full.thumbnail = thumbnails.next();
        full.thumbnail_alternatives = thumbnails.collect();
        full.duration = full.duration.or(item.duration);
        full.source_description = full.source_description.or(item.source_description);
        if !full.is_audio_only() {
            full.orientation = full.orientation.or(prior_orientation);
        }
        full.view_count = full.view_count.or(item.view_count);
        full.like_count = full.like_count.or(item.like_count);
        full.comment_count = full.comment_count.or(item.comment_count);
        full.license = full.license.or(item.license);
        full.availability = full.availability.or(item.availability);
        full.published_on = full.published_on.or(item.published_on);
        full.source_index = item.source_index.or(full.source_index);
        full.playlist_title = item.playlist_title.or(full.playlist_title);
        full.media_id = full.media_id.or(item.media_id);
        full.link_times = item.link_times;
        Ok(full)
    }

    pub async fn batch_media_details(
        &self,
        items: Vec<MediaItem>,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> Result<MediaDetailsReport, String> {
        if items.is_empty() || items.len() > 20 {
            return Err("每次可补查 1 到 20 个条目的详情".into());
        }
        let mut report = MediaDetailsReport::default();
        let mut seen = HashSet::new();
        for batch in items.chunks(3) {
            let mut groups = Vec::<Vec<_>>::new();
            let mut sites = BTreeMap::new();
            let mut results = Vec::with_capacity(batch.len());
            for (index, item) in batch.iter().enumerate() {
                let key = item.identity();
                if !seen.insert(key.clone()) {
                    continue;
                }
                if web_url(&item.url).is_none() || item.playlist_index == Some(0) {
                    results.push((
                        index,
                        key,
                        item.title.clone(),
                        Err(SiteRequestError::from(
                            "条目包含无效链接或播放列表编号".to_owned(),
                        )),
                    ));
                    continue;
                }
                let group = queue
                    .and_then(|_| site_limits::site_for_url(&item.url))
                    .map_or(groups.len(), |site| {
                        *sites.entry(site).or_insert(groups.len())
                    });
                if group == groups.len() {
                    groups.push(Vec::new());
                }
                groups[group].push((index, key, item.clone()));
            }
            let mut jobs = tokio::task::JoinSet::new();
            for group in groups {
                let (tools, connection, queue) = (self.clone(), connection.clone(), queue.cloned());
                jobs.spawn(async move {
                    let mut results = Vec::with_capacity(group.len());
                    for (index, key, item) in group {
                        let title = item.title.clone();
                        let result = tools
                            .lookup_details(item, &connection, queue.as_ref())
                            .await;
                        results.push((index, key, title, result));
                    }
                    results
                });
            }
            while let Some(result) = jobs.join_next().await {
                results.extend(result.map_err(|_| "详情补查中断")?);
            }
            results.sort_unstable_by_key(|(index, ..)| *index);
            for (_, key, title, result) in results {
                match result {
                    Ok(item) => report.items.push(item),
                    Err(error) => {
                        report.warnings.push(format!("{title} · {}", error.message));
                        if let Some(until) = error.rate_limited_until {
                            report.rate_limited.push(MediaDetailWait { key, until });
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    async fn lookup_details(
        &self,
        item: MediaItem,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> Result<MediaItem, SiteRequestError> {
        if !item.is_flat {
            return Ok(item);
        }
        let url = item.url.clone();
        let details = async {
            tokio::time::timeout(
                Duration::from_secs(12),
                self.complete_subscription_metadata(item, connection, None),
            )
            .await
            .map_err(|_| "补查超时，请稍后重试".to_owned())?
        };
        match queue {
            Some(queue) => queue.gate_site_request(&url, details, |_| &[]).await,
            None => Ok(details.await?),
        }
    }

    pub async fn search(
        &self,
        source: &str,
        query: &str,
        limit: u32,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> Result<SearchResult, String> {
        let provider = if source == "all" {
            None
        } else {
            Some(
                SEARCH_PROVIDERS
                    .into_iter()
                    .find(|provider| provider.id == source)
                    .ok_or("请选择支持搜索的平台")?,
            )
        };
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 200 || query.chars().any(char::is_control) {
            return Err("请输入 1 到 200 个字符的搜索词".into());
        }
        if let Some(provider) = provider {
            if !(1..=50).contains(&limit) {
                return Err("每次搜索最多显示 50 条结果".into());
            }
            let attempt = self
                .search_provider(provider, query, limit, connection, queue)
                .await;
            if attempt.until.is_some() {
                return Ok(merge_search_results([(provider, attempt)]));
            }
            let result = attempt.result?;
            return Ok(SearchResult {
                items: result.items,
                warnings: result.warnings,
                sources: Vec::new(),
            });
        }

        if !(1..=CROSS_SOURCE_SEARCH_LIMIT).contains(&limit) {
            return Err(format!(
                "全部平台搜索时，每个平台最多显示 {CROSS_SOURCE_SEARCH_LIMIT} 条结果"
            ));
        }
        connection.validate()?;
        if self.yt_dlp.is_none() {
            return Err("未找到 yt-dlp，请在设置中检查下载组件".into());
        }
        let [youtube, bilibili, soundcloud] = SEARCH_PROVIDERS;
        let (youtube_result, bilibili_result, soundcloud_result) = tokio::join!(
            self.search_provider(youtube, query, limit, connection, queue),
            self.search_provider(bilibili, query, limit, connection, queue),
            self.search_provider(soundcloud, query, limit, connection, queue),
        );
        Ok(merge_search_results([
            (youtube, youtube_result),
            (bilibili, bilibili_result),
            (soundcloud, soundcloud_result),
        ]))
    }

    async fn search_provider(
        &self,
        provider: SearchProvider,
        query: &str,
        limit: u32,
        connection: &Connection,
        queue: Option<&Queue>,
    ) -> SearchAttempt {
        let target = format!("{}{limit}:{query}", provider.extractor);
        let permit = match queue
            .map(|queue| queue.begin_site_probe(provider.site.to_owned()))
            .transpose()
        {
            Ok(permit) => permit,
            Err(wait) => {
                return SearchAttempt {
                    result: Err(wait.message.into()),
                    until: wait.until,
                }
            }
        };
        let (result, outcome) = self
            .search_provider_items(provider, &target, limit, connection)
            .await;
        let until = match permit.map(|permit| permit.complete(outcome)).transpose() {
            Ok(until) => until.flatten(),
            Err(error) => {
                return SearchAttempt {
                    result: Err(error),
                    until: None,
                }
            }
        };
        SearchAttempt { result, until }
    }

    async fn search_provider_items(
        &self,
        provider: SearchProvider,
        target: &str,
        limit: u32,
        connection: &Connection,
    ) -> (Result<Analysis, String>, SiteProbeResult) {
        let response = self
            .probe(
                target,
                Probe::Playlist(PlaylistRange::FIRST.argument()),
                connection,
            )
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                let outcome = if probe_http_status(&error) == Some(429) {
                    SiteProbeResult::Limited
                } else {
                    SiteProbeResult::Inconclusive
                };
                return (Err(error), outcome);
            }
        };
        let mut seen = BTreeSet::new();
        let mut items: Vec<_> = response.document["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| media_from_json(entry, None, Some(provider.label)))
            .filter(|item| seen.insert(item.identity()))
            .take(limit as usize)
            .collect();
        let mut limited = response.rate_limited;
        if provider.id == "bilibili" {
            if !limited {
                limited = self
                    .name_bilibili_search_results(&mut items, connection)
                    .await;
            }
            for (index, item) in items.iter_mut().enumerate() {
                if item.title == UNTITLED_MEDIA {
                    item.title = bilibili_search_label(&item.url, index + 1);
                }
            }
        }
        let outcome = if limited {
            SiteProbeResult::Limited
        } else if response.warning.is_some() {
            SiteProbeResult::Inconclusive
        } else {
            SiteProbeResult::Accepted
        };
        let mut warnings: Vec<_> = response.warning.into_iter().collect();
        if limited
            && !warnings
                .iter()
                .any(|message| probe_http_status(message) == Some(429))
        {
            warnings.push(throttled_probe_hint(target).into());
        }
        (Ok(Analysis { items, warnings }), outcome)
    }

    async fn name_bilibili_search_results(
        &self,
        items: &mut [MediaItem],
        connection: &Connection,
    ) -> bool {
        // yt-dlp's flat Bilibili search exposes URLs and IDs without titles.
        let mut lookups = tokio::task::JoinSet::new();
        for (index, url) in items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.title == UNTITLED_MEDIA)
            .filter_map(|(index, item)| {
                let mut url = web_url(&item.url)?;
                bilibili_item_id(&url)?;
                url.set_scheme("https").ok()?;
                Some((index, url))
            })
            .take(BILIBILI_SEARCH_TITLE_LIMIT)
        {
            let tools = self.clone();
            let connection = connection.clone();
            lookups.spawn(async move {
                let probed = tokio::time::timeout(
                    BILIBILI_SEARCH_TITLE_TIMEOUT,
                    tools.probe(url.as_str(), Probe::Media(None), &connection),
                )
                .await;
                (index, probed)
            });
        }
        let mut limited = false;
        while let Some(result) = lookups.join_next().await {
            match result {
                Ok((index, Ok(Ok(probed)))) => {
                    limited |= probed.rate_limited;
                    if let Some(title) = field(&probed.document, "title") {
                        items[index].title = title.chars().take(300).collect();
                    }
                }
                Ok((_, Ok(Err(error)))) => limited |= probe_http_status(&error) == Some(429),
                _ => {}
            }
        }
        limited
    }

    pub async fn download(
        &self,
        task: &Task,
        settings: &Settings,
        mut cancelled: watch::Receiver<bool>,
        mut finish_recording: watch::Receiver<bool>,
        archive_entries: Option<&str>,
        update: impl Fn(Update),
    ) -> Result<DownloadOutcome, String> {
        if *cancelled.borrow() {
            return Err("任务已暂停".into());
        }
        if crate::output_folders::DestinationCheck::for_task(task)
            .is_some_and(|check| !check.available())
        {
            return Err(
                if task.require_existing_destination && !task.subscription_origins.is_empty() {
                    crate::subscriptions::destination::UNAVAILABLE.into()
                } else {
                    crate::output_folders::DESTINATION_UNAVAILABLE.into()
                },
            );
        }
        let options = &task.options;
        if let Some(reason) = options.selection.known_rejection(&task.item) {
            return Ok(DownloadOutcome::Filtered(reason));
        }
        live_recording::validate_source(options, &task.item)?;
        let file_time = options.advanced.file_time;
        let preserve_server_time = file_time == Some(crate::file_times::Policy::Server);
        let use_publication_date = file_time == Some(crate::file_times::Policy::Published);
        let segmented_hls = !options.hls_sections.is_empty();
        if segmented_hls && live_recording::can_record(options, &task.item) {
            return Err("HLS 分段适用于已结束的点播清单".into());
        }
        let clip_ranges = options.clip_ranges();
        let clipping = !clip_ranges.is_empty();
        let remove_ranges = crate::segment_removal::normalize(&options.remove_ranges)?;
        let removing = !remove_ranges.is_empty();
        let size_limits = if task.ignore_size_limits {
            SizeLimits::default()
        } else {
            options.size_limits
        };
        let dynamic_media = options.tracks_actual_media_files();
        let editing = if options.wants_video() && options.container == "mov" {
            Some(editing_video::Target::ProResMov)
        } else if options.edit_compatible_mp4 {
            Some(editing_video::Target::Mp4)
        } else {
            None
        };
        let report_media = dynamic_media || editing.is_some() || removing;
        if options.mode == Mode::Chat {
            crate::replay_chat::validate_source(&task.item)?;
        }
        let subtitle_filter = options.selection.source_subtitle_filter.as_ref();
        let tracks = if options.wants_subtitles() || subtitle_filter.is_some() {
            let probe = tokio::select! {
                _ = cancelled.changed() => return Err("任务已暂停".into()),
                tracks = self.probe_subtitle_tracks(&task.item, &settings.connection, options.transfer.extractor_retry, subtitle_filter) => tracks.inspect_err(|error| {
                    note_download_network_failure(error, &update);
                })?,
            };
            if subtitle_filter.is_some() && probe.rate_limited {
                let error = throttled_probe_hint(&task.item.url);
                note_download_network_failure(error, &update);
                return Err(error.into());
            }
            if !probe.source_matches {
                return Ok(DownloadOutcome::Filtered(crate::selection::Rejection::SourceSubtitles));
            }
            if options.wants_subtitles() { probe.tracks } else { Vec::new() }
        } else {
            Vec::new()
        };
        let subtitle_selection = options.subtitle_selection();
        let selected_subtitles = subtitle_selection.for_item(&tracks);
        let original_subtitles = options.saves_native_subtitles();
        let subtitle_format =
            crate::subtitle_formats::download_format(&options.subtitle_format, clipping);
        let fallback = options.needs_transcription(!selected_subtitles.is_empty());
        if fallback {
            if !settings.transcription.is_configured() {
                return Err("请在「语音转写」中启用语音转写后重试。".into());
            }
            settings.transcription.validate()?;
        } else if selected_subtitles.is_empty() {
            if options.exports_only_subtitles()
                && matches!(subtitle_selection, SubtitleSelection::Priority(_))
            {
                return Ok(DownloadOutcome::Filtered(
                    crate::selection::Rejection::SubtitleLanguage,
                ));
            }
            if options.mode == Mode::Subs {
                return Err("这个链接没有可用的所选字幕".into());
            }
        }
        let requires_ffmpeg = options.wants_video()
            || options.mode == Mode::Audio
            || fallback
            || options.advanced.converts_thumbnails()
            || (!selected_subtitles.is_empty() && matches!(subtitle_format, "srt" | "ass" | "lrc"));
        if requires_ffmpeg && (self.ffmpeg.is_none() || self.ffprobe.is_none()) {
            return Err("当前导出方式需要 FFmpeg 与 ffprobe，请在设置中检查下载组件".into());
        }

        let site = site_limits::site_for_url(&task.item.url);
        let mut connection = settings
            .connection
            .prepare_for_download(&options.transfer, site.as_deref())?;
        self.apply_video_password(&task.item.url, &mut connection)
            .await?;
        let (mut command, cache_lease) = self.command(&connection).await?;
        command.args(size_limits.source_arguments());
        let archive = if archive::eligible(task) {
            let archive = WorkerArchive::prepare(archive_entries)?;
            command.arg("--download-archive").arg(archive.path());
            Some(archive)
        } else {
            None
        };
        let live = if live_recording::can_record(options, &task.item) {
            if options.keep_audio_source || options.keeps_native_video_source() {
                return Err("保留转换前媒体适用于点播内容。请等待回放或关闭此选项。".into());
            }
            if removing {
                return Err("移除片段适用于点播视频，请等待回放可用。".into());
            }
            Some(LiveRecording::prepare(
                &mut command,
                self.ffmpeg.as_deref().ok_or("录制需要 FFmpeg")?,
                self.ffprobe.as_deref().ok_or("录制需要 ffprobe")?,
            )?)
        } else {
            None
        };
        set_media_target(&mut command, task.item.playlist_index);
        if options.mode == Mode::Chat && task.item.playlist_index.is_none() {
            command.args(["--playlist-items", "1"]);
        }
        let staging = staging_dir(task);
        prepare_staging_directory(task, &staging)?;
        if removing && staging.join(crate::segment_removal::CHECKPOINT).is_file() {
            // A previously interrupted postprocess may have already shifted some timelines.
            fs::remove_dir_all(&staging)
                .map_err(|error| format!("无法清理上次中断的片段处理。{error}"))?;
            prepare_staging_directory(task, &staging)?;
        }
        let parallel_http = crate::http_accelerator::configure(
            &mut command,
            &staging,
            self.aria2_path().as_deref(),
            options,
            &settings.connection,
            site.as_deref(),
            live.is_none()
                && crate::http_accelerator::source_compatible(options, size_limits)
                && crate::http_accelerator::connection_compatible(
                    &settings.connection,
                    site.as_deref(),
                ),
        )
        .await?;
        let fragment_work = if crate::source_fragments::enabled(options) && live.is_none() {
            let work = match &parallel_http {
                Some(active) => active.directory.clone(),
                None => crate::source_fragments::prepare(&staging)?,
            };
            command.arg("--keep-fragments");
            Some(work)
        } else {
            None
        };
        let transfer_work = fragment_work.as_deref().or(parallel_http
            .as_ref()
            .map(|active| active.directory.as_path()));
        if let Some(work) = transfer_work {
            let mut temp = OsString::from("temp:");
            temp.push(work);
            command.arg("--paths").arg(temp);
        }
        let output_template = download_template(options, clip_ranges.len());
        let render_audio = options.renders_audio();
        let audio_clip = clipping && options.mode == Mode::Audio;
        command.arg(if preserve_server_time {
            "--mtime"
        } else {
            "--no-mtime"
        });
        if use_publication_date {
            command.args([
                "--print",
                crate::file_times::PRINT_METADATA,
                "--no-quiet",
                "--no-simulate",
            ]);
        }
        if options.advanced.chapter_sidecar.is_some() {
            command.args([
                "--print",
                &format!(
                    "video:{}{}",
                    crate::chapter_export::REPORT_PREFIX,
                    crate::chapter_export::SOURCE_FIELDS
                ),
                "--no-quiet",
                "--no-simulate",
            ]);
        }
        let save_webloc = options
            .advanced
            .source_link_formats()
            .any(|format| format == crate::advanced::SourceLinkFormat::Webloc);
        if save_webloc {
            command.args([
                "--print",
                crate::source_shortcut::PRINT_URL,
                "--no-quiet",
                "--no-simulate",
            ]);
        }
        command.args([
            "--print", transfer_progress::STREAMS_TEMPLATE, "--no-quiet", "--no-simulate",
            "--continue", "--no-overwrites",
            "--windows-filenames", "--newline", "--progress",
            "--progress-template", transfer_progress::TRANSFER_TEMPLATE,
            "--progress-template", transfer_progress::PROCESS_TEMPLATE,
            "--paths",
        ]);
        let mut home = OsString::from("home:");
        home.push(&staging);
        command.arg(home);
        if !render_audio {
            command.args(["--output", &output_template]);
        }
        let selection = &options.selection;
        command.args(crate::replay_chat::selection_arguments(options, &task.item));
        if !selection.is_empty() {
            command.args([
                "--print",
                crate::selection::ACCEPTED_TEMPLATE,
                "--no-quiet",
                "--no-simulate",
            ]);
        }
        if clipping {
            command.args([
                "--print",
                clips::REPORT_TEMPLATE,
                "--no-quiet",
                "--no-simulate",
            ]);
            if options.saves_subtitle_sidecars() && !selected_subtitles.is_empty() {
                command
                    .arg("--output")
                    .arg(clips::subtitle_template(&output_template));
                // yt-dlp also checks alongside the temporary video for existing source subtitles.
                // Keep that lookup away from already-retimed subtitles on a resumed task.
                let mut temp = OsString::from("temp:");
                temp.push(clips::subtitle_temp_directory(&staging));
                command.arg("--paths").arg(temp);
            }
        } else if segmented_hls {
            command.args([
                "--print",
                hls_sections::PRINT_OUTPUT,
                "--print",
                hls_sections::PRINT_SOURCE_STATE,
                "--no-quiet",
                "--no-simulate",
            ]);
        } else if report_media {
            command.args([
                "--print",
                "after_move:QD_MEDIA %(filepath)j",
                "--no-quiet",
                "--no-simulate",
            ]);
        }
        let mut advanced = options.advanced.clone();
        advanced.media_tags = advanced.resolved_media_tags(&task.item);
        if live.is_none() {
            advanced.wait_for_video = None;
        }
        if selected_subtitles.is_empty() {
            advanced.embed_subtitles = false;
        }
        command.args(advanced.filename_context_arguments(&task.item));
        command.args(advanced.arguments(options.advanced_target())?);

        let source_tracks = (live.is_none() && crate::source_tracks::enabled(options))
            .then(|| {
                crate::source_tracks::configure(
                    &mut command,
                    &staging,
                    transfer_work.unwrap_or(&staging),
                    options.advanced.ascii_filenames,
                )
            })
            .transpose()?;
        let _removal_plugin = removing
            .then(|| crate::segment_removal::configure(&mut command, &remove_ranges, &staging))
            .transpose()?;
        let _audio_render = (render_audio || audio_clip)
            .then(|| {
                crate::audio_render::configure(&mut command, options, &staging, &output_template)
            })
            .transpose()?;
        let _media_source = (options.keep_audio_source || options.keeps_native_video_source())
            .then(|| {
                crate::media_source::configure(
                    &mut command,
                    &staging,
                    transfer_work.unwrap_or(&staging),
                    if render_audio {
                        crate::audio_render::SOURCE_SUFFIX
                    } else {
                        ""
                    },
                )
            })
            .transpose()?;
        let selected_cover = options
            .advanced
            .thumbnail_choice
            .as_ref()
            .filter(|choice| choice.matches(&task.item));
        let _source_cover = selected_cover
            .map(|choice| crate::source_cover::configure(&mut command, choice))
            .transpose()?;

        let _format_resources = download_media_arguments(&mut command, options, fallback)?;
        add_clip_arguments(&mut command, &clip_ranges, options.fast_clip);
        if audio_clip {
            let codec = if options.precise_audio_clip() {
                "ffmpeg_o:-vn -sn -dn -map_chapters -1 -c:a pcm_f32le -f matroska"
            } else {
                "ffmpeg_o:-vn -sn -dn -map_chapters -1"
            };
            command.args(["--downloader", "ffmpeg", "--downloader-args", codec]);
        }
        live_recording::apply_limit(&mut command, options, &task.item);

        if !selected_subtitles.is_empty() {
            command.args(subtitle_arguments(
                &selected_subtitles,
                subtitle_selection == SubtitleSelection::AllManual,
                subtitle_format,
                &options.subtitle_source_formats,
                self.ffmpeg.is_some(),
                advanced.embed_subtitles,
                options.saves_subtitle_sidecars(),
            )?);
            if original_subtitles {
                command.args([
                    "--print",
                    crate::subtitle_formats::ORIGINAL_REPORT_TEMPLATE,
                    "--no-quiet",
                    "--no-simulate",
                ]);
            }
        }
        if options.wants_cover() && advanced.thumbnail_selection.is_none() {
            command.arg("--write-thumbnail");
        }
        if options.wants_description() {
            command.arg("--write-description");
        }

        let input = tokio::select! {
            _ = cancelled.changed() => return Err("任务已暂停".into()),
            input = self.set_download_input(&mut command, &task.item, &settings.connection) => input?,
        };
        update(Update::Started);
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("无法启动下载。{error}"))?;
        let pid = child.id();
        let (send, mut receive) = mpsc::channel(64);
        let split_wait_progress = advanced.wait_for_video.is_some();
        tokio::spawn(read_lines(
            child.stdout.take().expect("configured stdout"),
            send.clone(),
            split_wait_progress,
        ));
        tokio::spawn(read_lines(
            child.stderr.take().expect("configured stderr"),
            send,
            split_wait_progress,
        ));
        let mut last_error = None;
        let mut netrc_warning = None;
        let mut source_cover_unavailable = false;
        let mut parallel_http_status = None;
        let mut youtube_throttled = false;
        let youtube = is_youtube_probe(&task.item.url);
        let mut archive_hit = false;
        let mut rejected = None;
        let mut selection_accepted = false;
        let mut size_result = None;
        let mut reported_media = Vec::<PathBuf>::new();
        let mut reported_hls = Vec::<hls_sections::Output>::new();
        let mut reported_clips = Vec::<ClipOutput>::new();
        let mut reported_subtitles = Vec::<PathBuf>::new();
        let mut recording_poll = tokio::time::interval(Duration::from_millis(450));
        recording_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_recorded = 0.0;
        let mut publication_metadata = None;
        let mut chapter_metadata = None;
        let mut webloc_sources = HashSet::new();
        let mut removal_duration = None;
        let mut reported_removal_durations = Vec::new();
        let mut removal_rejected = false;
        let mut media_issues = Vec::new();
        let mut transfer = transfer_progress::Reporter::default();
        loop {
            tokio::select! {
                changed = cancelled.changed() => {
                    if changed.is_err() || *cancelled.borrow() {
                        terminate(&mut child, pid).await;
                        return Err("任务已暂停".into());
                    }
                }
                changed = finish_recording.changed(), if live.is_some() => {
                    if changed.is_ok() && *finish_recording.borrow() {
                        if let Some(live) = &live {
                            if let Err(error) = live.finish() {
                                terminate(&mut child, pid).await;
                                return Err(error);
                            }
                        }
                    }
                }
                _ = recording_poll.tick(), if live.is_some() => {
                    if let Some(seconds) = live.as_ref().and_then(LiveRecording::seconds) {
                        if seconds > last_recorded {
                            last_recorded = seconds;
                            update(Update::Recording(seconds));
                        }
                    }
                }
                line = receive.recv() => {
                    let Some(line) = line else { break };
                    if split_wait_progress {
                        if let Some(probe) = live_recording::check_progress(&line, crate::subscriptions::now_seconds()) {
                            update(probe);
                            continue;
                        }
                    }
                    if options.live_limit_seconds.is_some() && live_recording::source_no_longer_live(&line) {
                        terminate(&mut child, pid).await;
                        return Err("来源当前未开播或已转为回放。请重新解析链接后选择录制或下载。".into());
                    }
                    if segmented_hls && hls_sections::rejected(&line) {
                        terminate(&mut child, pid).await;
                        fs::remove_dir_all(&staging)
                            .map_err(|error| format!("无法清理已停止的 HLS 分段。{error}"))?;
                        return Err("此清单无法使用原生下载器精确分段。可以选整条下载。".into());
                    }
                    if let Some(progress) = parallel_http.as_ref().and_then(|_| crate::http_accelerator::progress(&line)) {
                        update(progress);
                    } else if let Some(code) = parallel_http.as_ref().and_then(|_| crate::http_accelerator::response_status(&line)) {
                        if parallel_http_status != Some(429) {
                            parallel_http_status = Some(code);
                        }
                        youtube_throttled |= youtube && code == 429;
                    } else if let Some(report) = line.strip_prefix(transfer_progress::STREAMS_PREFIX) {
                        transfer.select(report);
                    } else if let Some(report) = line.strip_prefix(transfer_progress::TRANSFER_PREFIX) {
                        if let Some(event) = transfer.transfer(report) {
                            update(event);
                        }
                    } else if let Some(json) = line.strip_prefix(crate::file_times::REPORT_PREFIX) {
                        if use_publication_date && publication_metadata.is_none() {
                            publication_metadata = serde_json::from_str::<Value>(json).ok();
                        }
                    } else if let Some(json) = line.strip_prefix(crate::chapter_export::REPORT_PREFIX) {
                        if options.advanced.chapter_sidecar.is_some() && chapter_metadata.is_none() {
                            chapter_metadata = serde_json::from_str::<Value>(json).ok();
                        }
                    } else if removing && line.contains(crate::segment_removal::WHOLE_VIDEO_WARNING) {
                        removal_rejected = true;
                    } else if let Some(json) = line.strip_prefix(crate::segment_removal::SOURCE_PREFIX).filter(|_| removing) {
                        let source = serde_json::from_str::<Value>(json).unwrap_or(Value::Null);
                        if source["live"] == true {
                            terminate(&mut child, pid).await;
                            return Err("移除片段适用于点播视频，请等待回放可用。".into());
                        }
                        match crate::segment_removal::expected_duration(&remove_ranges, source["duration"].as_f64()) {
                            Ok(expected) => removal_duration = Some(expected),
                            Err(error) => {
                                terminate(&mut child, pid).await;
                                return Err(error);
                            }
                        }
                    } else if let Some(duration) = line.strip_prefix(crate::segment_removal::RESULT_PREFIX).filter(|_| removing) {
                        if let Ok(duration) = serde_json::from_str::<f64>(duration) {
                            reported_removal_durations.push(duration);
                        }
                    } else if let Some(report) = line.strip_prefix("QD_CLIP ") {
                        if clipping {
                            if let Ok(output) = serde_json::from_str(report) {
                                reported_clips.push(output);
                            }
                        }
                    } else if let Some(report) = line.strip_prefix(crate::source_shortcut::REPORT_PREFIX) {
                        if save_webloc {
                            if let Some(url) = serde_json::from_str::<String>(report).ok().as_deref().and_then(web_url) {
                                webloc_sources.insert(url);
                            }
                        }
                    } else if let Some(path) = line.strip_prefix("QD_MEDIA ") {
                        if report_media {
                            if let Ok(path) = serde_json::from_str(path) {
                                reported_media.push(path);
                            }
                        }
                    } else if let Some(output) = line.strip_prefix(hls_sections::OUTPUT_PREFIX) {
                        if segmented_hls {
                            if let Ok(output) = serde_json::from_str(output) {
                                reported_hls.push(output);
                            }
                        }
                    } else if let Some(paths) = line.strip_prefix(crate::subtitle_formats::ORIGINAL_REPORT_PREFIX) {
                        if original_subtitles {
                            if let Ok(paths) = serde_json::from_str::<Vec<Option<PathBuf>>>(paths) {
                                reported_subtitles.extend(paths.into_iter().flatten());
                            }
                        }
                    } else if line.strip_prefix(crate::selection::ACCEPTED_PREFIX)
                        .is_some_and(|id| serde_json::from_str::<String>(id).is_ok())
                    {
                        selection_accepted = true;
                    } else if let Some(reason) = selection.rejection(&line) {
                        rejected = Some(reason);
                    } else if archive.is_some() && archive_entries.is_some()
                        && line.starts_with("[download] ")
                        && line.ends_with("has already been recorded in the archive")
                    {
                        archive_hit = true;
                    } else if let Some(rejection) = size_limits.source_rejection(&line) {
                        size_result = Some(rejection);
                    } else if let Some(processor) = line.strip_prefix(transfer_progress::PROCESS_STARTED_PREFIX) {
                        update(if processor == "Merger" { Update::MergingTracks } else { Update::Processing });
                    } else if reports_skipped_fragment(&line) {
                        update(Update::SourceFragmentsSkipped(true));
                    } else if crate::media_fixup::is_repair_line(&line) {
                        update(Update::Processing);
                    } else if let Some(event) = DiagnosticEvent::from_component_line(&line) {
                        netrc_warning = netrc_warning.or_else(|| connection.netrc_parse_hint(&line));
                        source_cover_unavailable |= selected_cover.is_some() && line.contains(crate::source_cover::UNAVAILABLE);
                        if let Some(issue) = crate::media_fixup::Issue::from_warning(&line) {
                            if !media_issues.contains(&issue) {
                                media_issues.push(issue);
                            }
                        }
                        update(Update::Diagnostic(event));
                        if youtube && !youtube_throttled {
                            youtube_throttled = probe_http_status(&line) == Some(429);
                        }
                        if let Some(message) = line.strip_prefix("ERROR:") {
                            last_error = Some(crate::video_password::hint(message).map(str::to_owned)
                                .unwrap_or_else(|| connection.redact(message.trim()).chars().take(600).collect()));
                        }
                    }
                }
            }
        }
        if let Some(seconds) = live.as_ref().and_then(LiveRecording::seconds) {
            update(Update::Recording(seconds.max(last_recorded)));
        }

        let status = child
            .wait()
            .await
            .map_err(|error| format!("无法读取下载结果。{error}"))?;
        drop(cache_lease);
        if let Some(result) = size_result {
            return Ok(DownloadOutcome::Limited {
                result,
                artifacts: None,
            });
        }
        if !status.success() {
            if source_cover_unavailable {
                return Err(crate::source_cover::UNAVAILABLE.into());
            }
            if youtube_throttled
                && (parallel_http_status == Some(429)
                    || last_error.as_deref().is_none_or(youtube_throttle_fallout))
            {
                return Err(YOUTUBE_DOWNLOAD_THROTTLED.into());
            }
            let message = parallel_http_status
                .map(|code| format!("多连接下载失败（HTTP {code}）。"))
                .or_else(|| {
                    netrc_warning
                        .filter(|_| last_error.as_deref().and_then(probe_http_status) != Some(429))
                        .map(str::to_owned)
                })
                .or(last_error)
                .unwrap_or_else(|| format!("下载组件退出。{status}"));
            if options.live_limit_seconds.is_some()
                && message.contains("This format cannot be partially downloaded")
            {
                return Err(
                    "所选直播轨道不支持限时录制。可选择其他轨道，或将录制时长改为不限制。".into(),
                );
            }
            if segmented_hls && message.ends_with("The downloaded file is empty") {
                return Err("此 HLS 分段没有可保存的媒体。请重新识别清单或选择其他分段。".into());
            }
            if let Some(hint) = unavailable_preferred_format(options, &message) {
                return Err(hint.into());
            }
            note_download_network_failure(&message, &update);
            return Err(if input.is_some() {
                friendly_error(&PROBE_URL.replace_all(&message, "[链接]"))
            } else {
                friendly_error(&message)
            });
        }
        if archive_hit
            && if report_media {
                reported_media.is_empty()
            } else {
                select_output(task, &staging).is_err()
            }
        {
            return Ok(DownloadOutcome::Archived);
        }
        if let Some(reason) = rejected.filter(|_| !selection_accepted) {
            return Ok(DownloadOutcome::Filtered(reason));
        }
        if selected_cover.is_some() && !crate::source_cover::saved(&staging) {
            return Err(crate::source_cover::WRITE_FAILED.into());
        }
        if source_tracks.is_some() {
            crate::source_tracks::finish(&staging)?;
        }
        if save_webloc {
            for path in output_files(&staging)?.into_iter().filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("webloc"))
            }) {
                crate::source_shortcut::repair_webloc(&path, &webloc_sources)?;
            }
        }
        if removing {
            if removal_rejected {
                return Err(crate::segment_removal::WHOLE_VIDEO.into());
            }
            let expected = removal_duration.ok_or(crate::segment_removal::MISSING_DURATION)?;
            if reported_removal_durations.is_empty()
                || reported_removal_durations
                    .iter()
                    .any(|duration| (duration - expected).abs() > 0.001)
            {
                return Err("下载组件未完成预定的片段移除。请核对来源时长与起止时间。".into());
            }
            update(Update::Processing);
            let ffprobe = self.ffprobe.as_deref().ok_or("成品时长校验需要 ffprobe")?;
            crate::segment_removal::verify(
                &staging,
                &reported_media,
                expected,
                ffprobe,
                &mut cancelled,
            )
            .await?;
        }
        if segmented_hls {
            let ffprobe = self.ffprobe.as_deref().ok_or("HLS 分段需要 ffprobe")?;
            update(Update::Processing);
            reported_media = hls_sections::checked_outputs(
                &staging,
                reported_hls,
                &options.hls_sections,
                ffprobe,
                &mut cancelled,
            )
            .await?;
        }
        if clipping {
            reported_media = clips::validate_outputs(&staging, &clip_ranges, &reported_clips)?;
            if options.saves_subtitle_sidecars() && !selected_subtitles.is_empty() {
                if *cancelled.borrow() {
                    return Err("任务已暂停".into());
                }
                update(Update::Processing);
                let clip_format = if options.subtitle_format == "lrc" {
                    "lrc"
                } else {
                    subtitle_format
                };
                clips::write_subtitles(&staging, &reported_clips, clip_format)?;
            }
        }
        let (mut originals, temporary_video_inputs) = if let Some(target) = editing {
            update(Update::Processing);
            let ffmpeg = self.ffmpeg.as_deref().ok_or("剪辑导出需要 FFmpeg")?;
            let ffprobe = self.ffprobe.as_deref().ok_or("剪辑导出需要 ffprobe")?;
            let normalized = editing_video::normalize(
                &staging,
                reported_media,
                editing_video::NormalizeOptions {
                    target,
                    split_chapters: options.advanced.split_chapters,
                    retain_inputs: options.wants_pack_audio(),
                    keep_source: options.keep_editing_source,
                    preserve_server_time,
                },
                ffmpeg,
                ffprobe,
                &mut cancelled,
            )
            .await?;
            (normalized.main, normalized.temporary_inputs)
        } else if dynamic_media {
            (
                original_media::files_in(&staging, reported_media)?,
                Vec::new(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        if options.mode == Mode::Audio
            && (options.uses_original_media() || options.audio_format == "best")
        {
            update(Update::Processing);
            let ffmpeg = self.ffmpeg.as_deref().ok_or("原始音轨需要 FFmpeg")?;
            let ffprobe = self.ffprobe.as_deref().ok_or("原始音轨需要 ffprobe")?;
            for path in &mut originals {
                *path = original_media::preserve_audio(
                    path,
                    ffmpeg,
                    ffprobe,
                    preserve_server_time,
                    options.keep_audio_source,
                    &mut cancelled,
                )
                .await?;
            }
        }
        if options.advanced.converts_thumbnails() {
            update(Update::Processing);
            let ffmpeg = self.ffmpeg.as_deref().ok_or("封面转换需要 FFmpeg")?;
            options
                .advanced
                .convert_archived_thumbnails(&staging, ffmpeg, &mut cancelled)
                .await?;
        }
        if fallback {
            update(Update::Processing);
            let ffmpeg = self.ffmpeg.as_deref().ok_or("本地转写需要 FFmpeg")?;
            let extension = if options.wants_video() {
                &options.container
            } else {
                "wav"
            };
            let files: Vec<_> = if dynamic_media {
                originals.clone()
            } else {
                output_files(&staging)?
                    .into_iter()
                    .filter(|file| {
                        file.extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
                    })
                    .collect()
            };
            if files.is_empty() {
                return Err("未找到可用于本地转写的音轨".into());
            }
            let transcript = if options.advanced.ascii_filenames {
                "transcript"
            } else {
                "转写"
            };
            for file in &files {
                let name = file.file_stem().unwrap_or_default().to_string_lossy();
                let output_base = staging.join(format!("{name}.{transcript}"));
                let subtitle = transcription::transcribe(
                    &settings.transcription,
                    ffmpeg,
                    file,
                    &output_base,
                    crate::subtitle_formats::transcription_format(&options.subtitle_format),
                    cancelled.clone(),
                )
                .await?;
                if original_subtitles {
                    reported_subtitles.push(subtitle);
                }
            }
            if !options.wants_video() {
                for file in files {
                    fs::remove_file(file)
                        .map_err(|error| format!("无法清理转写临时音频。{error}"))?;
                }
            }
        }
        if options.wants_subtitles() && options.subtitle_format == "txt" {
            export_text_subtitles(&staging)?;
        }
        let audio_files = if options.wants_pack_audio() {
            update(Update::Processing);
            let ffmpeg = self.ffmpeg.as_deref().ok_or("独立音轨需要 FFmpeg")?;
            let ffprobe = self.ffprobe.as_deref().ok_or("独立音轨需要 ffprobe")?;
            let files = crate::pack_audio::export(
                &staging,
                &originals,
                crate::pack_audio::ExportOptions {
                    format: &options.audio_format,
                    bitrate: options.bitrate,
                    audio_quality: options.audio_quality,
                    loudness: options.audio_loudness,
                    ascii_filenames: options.advanced.ascii_filenames,
                    preserve_server_time,
                },
                ffmpeg,
                ffprobe,
                &mut cancelled,
            )
            .await?;
            artifact_names(&files)?
        } else {
            Vec::new()
        };
        let media_files = if dynamic_media {
            artifact_names(&originals)?
        } else {
            Vec::new()
        };
        let subtitle_files = if reported_subtitles.is_empty() {
            Vec::new()
        } else {
            artifact_names(&original_media::files_in(&staging, reported_subtitles)?)?
        };
        let chapter_issue = if let Some(format) = options.advanced.chapter_sidecar {
            if *cancelled.borrow() {
                return Err("任务已暂停".into());
            }
            crate::chapter_export::write_sidecar(
                &staging,
                chapter_metadata.as_ref().unwrap_or(&Value::Null),
                format,
                options.advanced.ascii_filenames,
            )?
        } else {
            None
        };
        let output =
            select_output_for_files(task, &staging, &media_files, &subtitle_files, &audio_files)
                .map_err(|error| {
                    if options.mode == Mode::Chat && youtube_throttled {
                        return YOUTUBE_DOWNLOAD_THROTTLED.into();
                    }
                    if error == "没有可保存的素材" {
                        chapter_issue.map_or(error, str::to_owned)
                    } else {
                        error
                    }
                })?;
        if options.mode == Mode::Audio && options.audio_format == "m4a" {
            update(Update::Processing);
            let ffprobe = self
                .ffprobe
                .as_deref()
                .ok_or("校验 M4A 音轨需要 ffprobe，请在设置中检查下载组件。")?;
            let paths = media_check_candidates(
                &staging,
                &output,
                options,
                &media_files,
                &subtitle_files,
                "m4a",
            );
            validate_m4a_outputs(&paths, ffprobe, &mut cancelled).await?;
        }
        if input.is_some()
            && options.wants_video()
            && !clipping
            && !removing
            && !options.advanced.split_chapters
            && options.advanced.chapter_filter().is_none()
            && options
                .advanced
                .remove_chapters
                .as_deref()
                .is_none_or(|pattern| pattern.trim().is_empty())
            && options.advanced.sponsor_remove.is_empty()
            && output.is_file()
        {
            let ffprobe = self.ffprobe.as_deref().ok_or("校验抖音正片需要 ffprobe")?;
            let media =
                crate::history_merge::inspect_output_cancellable(&output, ffprobe, &mut cancelled)
                    .await?;
            let full_duration = task.item.duration.is_none_or(|expected| {
                media
                    .duration
                    .is_some_and(|actual| actual + 1.5 >= expected)
            });
            if !full_duration
                || !media.tracks.iter().any(|track| track.kind == "video")
                || !media.tracks.iter().any(|track| track.kind == "audio")
            {
                fs::remove_file(&output).map_err(|_| "抖音成品校验失败，且无法清理暂存文件。")?;
                return Err("抖音成品未通过正片时长或音视频轨道校验。请重新解析后下载。".into());
            }
        }
        // Leave input names in staging until post-processing has finished so a retry can reuse them.
        for path in temporary_video_inputs {
            fs::remove_file(path)
                .map_err(|error| format!("无法清理剪辑转换前的临时文件。{error}"))?;
        }
        if let Some(active) = &parallel_http {
            crate::http_accelerator::check_finished(&active.directory)?;
        }
        if let Some(work) = fragment_work {
            update(Update::Processing);
            let directory = staging.clone();
            let ascii = options.advanced.ascii_filenames;
            let signal = cancelled.clone();
            tokio::task::spawn_blocking(move || {
                crate::source_fragments::finish(&directory, &work, ascii, &signal)
            })
            .await
            .map_err(|_| "原始分片打包中断。")??;
        } else if let Some(active) = parallel_http {
            fs::remove_dir_all(active.directory)
                .map_err(|error| format!("无法清理多连接下载的暂存目录。{error}"))?;
        }
        let entries = archive.map_or_else(Vec::new, |archive| {
            archive.new_entries().unwrap_or_else(|error| {
                eprintln!("成品已保存，未能读取 yt-dlp 归档记录。{error}");
                Vec::new()
            })
        });
        let publication_time = use_publication_date.then(|| {
            let seconds =
                crate::file_times::publication_seconds(publication_metadata.as_ref(), &task.item);
            crate::file_times::PublicationTime::apply_to_files(
                seconds,
                finished_output_files(&staging, options),
            )
        });
        let inspected = if let Some(ffprobe) = self.ffprobe.as_deref().filter(|_| options.wants_video()) {
            let paths = media_check_candidates(
                &staging,
                &output,
                options,
                &media_files,
                &subtitle_files,
                &options.container,
            );
            crate::saved_video_audio::inspect(&staging, paths, ffprobe, &mut cancelled).await
        } else {
            crate::saved_video_audio::Inspection::default()
        };
        use crate::model::MissingAttachment;
        let mut missing_subtitle_tracks = if options.wants_subtitles() && !fallback {
            subtitle_selection.unavailable_tracks(&tracks, &selected_subtitles)
        } else {
            Vec::new()
        };
        let unavailable = !missing_subtitle_tracks.is_empty();
        let mut missing_attachments = Vec::new();
        if options.saves_subtitle_sidecars() || options.wants_cover() || options.wants_description() {
            if let Ok(files) = finished_output_files(&staging, options) {
                missing_attachments = crate::output_inventory::missing_file_attachments(
                    task, &files, &subtitle_files,
                );
                if options.saves_subtitle_sidecars() && !selected_subtitles.is_empty() {
                    missing_subtitle_tracks.extend(crate::output_inventory::missing_saved_subtitle_tracks(
                        task, &files, &subtitle_files, &selected_subtitles,
                    ));
                }
            }
        }
        if options.saves_subtitle_sidecars() && !missing_subtitle_tracks.is_empty()
            && !missing_attachments.contains(&MissingAttachment::Subtitle)
        {
            missing_attachments.insert(0, MissingAttachment::Subtitle);
        }
        if options.advanced.embed_subtitles && (unavailable || inspected.min_subtitle_tracks
            .is_some_and(|count| count < selected_subtitles.len().max(1)))
        {
            missing_attachments.push(MissingAttachment::EmbeddedSubtitles);
        }
        if *cancelled.borrow() {
            return Err("任务已暂停".into());
        }
        let artifacts = DownloadArtifacts {
            entries,
            media_files,
            subtitle_files,
            audio_files,
            publication_time,
            media_issues,
            missing_attachments,
            missing_subtitle_tracks,
            video_audio: inspected.audio,
        };
        if size_limits.scope == SizeScope::Output && !size_limits.is_empty() {
            let size = output_size(&staging, options)?;
            if let Some(result) = size_limits.check(size) {
                return Ok(DownloadOutcome::Limited {
                    result,
                    artifacts: Some(artifacts),
                });
            }
        }
        Ok(DownloadOutcome::Published(artifacts))
    }
}

fn reports_skipped_fragment(line: &str) -> bool {
    let Some(message) = line.strip_prefix("[download] ") else {
        return false;
    };
    message
        .strip_prefix("Skipping fragment ")
        .or_else(|| {
            message
                .rsplit_once("; Skipping fragment ")
                .map(|(_, number)| number)
        })
        .and_then(|number| number.strip_suffix(" ..."))
        .is_some_and(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
}

fn artifact_names(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    paths
        .iter()
        .map(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_owned)
                .ok_or_else(|| "无法读取成品文件名".into())
        })
        .collect()
}

fn media_check_candidates(
    root: &Path,
    output: &Path,
    options: &DownloadOptions,
    media_files: &[String],
    subtitle_files: &[String],
    extension: &str,
) -> Vec<PathBuf> {
    if !media_files.is_empty() {
        return media_files.iter().map(|name| root.join(name)).collect();
    }
    if output.is_file() {
        return vec![output.to_path_buf()];
    }
    let chapters = options
        .advanced
        .split_chapters
        .then(|| crate::output_inventory::chapter_output_directory(root).ok().flatten())
        .flatten();
    std::iter::once(root)
        .chain(chapters.as_deref())
        .flat_map(|parent| output_files(parent).unwrap_or_default())
        .filter(|path| {
            path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
                && path.file_name().and_then(|name| name.to_str()).is_some_and(|name| {
                    !options.advanced.is_chapter_sidecar(name)
                        && !subtitle_files.iter().any(|subtitle| subtitle == name)
                })
        })
        .collect()
}

async fn validate_m4a_outputs(
    paths: &[PathBuf],
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    if paths.is_empty() {
        return Err("未找到可校验的 M4A 成品。".into());
    }
    let mut invalid = false;
    for path in paths {
        if !crate::history_merge::has_readable_audio(path, ffprobe, cancel).await? {
            // Remove only the invalid file so a retry will not reuse it with --no-overwrites.
            fs::remove_file(path).map_err(|error| {
                format!("M4A 成品没有音轨，且无法清理暂存文件。{error}")
            })?;
            invalid = true;
        }
    }
    if invalid {
        return Err("M4A 成品没有可读取的音轨，请重新下载。".into());
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires bundled FFmpeg and ffprobe"]
async fn rejects_and_removes_header_only_m4a_before_publication() {
    let root = tempfile::tempdir().unwrap();
    let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
    let tools = Tools::discover(&resources, root.path().join("cache"));
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
    let bad = root.path().join("header-only.m4a");
    let good = root.path().join("valid.m4a");
    for (path, duration) in [(&bad, "0"), (&good, "1")] {
        let output = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440",
                "-t",
                duration,
                "-c:a",
                "aac",
                "-f",
                "ipod",
            ])
            .arg(path)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(path.metadata().unwrap().len() > 0);
    }
    let (_active, mut cancel) = watch::channel(false);
    let error = validate_m4a_outputs(&[bad.clone(), good.clone()], ffprobe, &mut cancel)
        .await
        .unwrap_err();
    assert!(error.contains("M4A 成品没有可读取的音轨"), "{error}");
    assert!(!bad.exists());
    assert!(good.is_file());
}

fn download_template(options: &DownloadOptions, clips: usize) -> String {
    let template = options
        .advanced
        .output_template()
        .unwrap_or_else(|| "%(title).160B.%(ext)s".into());
    if clips > 1 {
        return clips::numbered_template(&template, options.advanced.ascii_filenames);
    }
    if !options.hls_sections.is_empty() {
        return hls_sections::template(&template);
    }
    template
}

fn download_media_arguments(
    command: &mut Command,
    options: &DownloadOptions,
    transcribe_fallback: bool,
) -> Result<Vec<tempfile::TempDir>, String> {
    let mut resources = Vec::new();
    let quality_cap = options
        .quality
        .filter(|_| options.advanced.format_selector().is_none());
    let short_edge = options.quality_basis == QualityBasis::ShortEdge;
    if options.selection.orientation.is_some()
        || options.selection.min_source_resolution.is_some()
        || (options.wants_video() && short_edge && quality_cap.is_some())
    {
        resources.push(video_quality::configure(command)?);
    }
    if options.mode == Mode::Chat {
        command.args([
            "--skip-download",
            "--ignore-no-formats-error",
            "--write-subs",
            "--sub-langs",
            "^live_chat$",
            "--sub-format",
            "json",
            "--abort-on-unavailable-fragments",
        ]);
    } else if options.mode == Mode::Cover {
        command.args(["--skip-download", "--ignore-no-formats-error"]);
    } else if options.wants_video() {
        let cap = if let Some(quality) = quality_cap {
            if short_edge {
                format!("[__quickdownload_short_edge<={quality}]")
            } else {
                format!("[height<=?{quality}]")
            }
        } else {
            String::new()
        };
        let container = options.container.as_str();
        let format = options.advanced.format_selector().map_or_else(
            || {
                let filters = video_preference_filters(options);
                let quality_first = options
                    .advanced
                    .format_sort
                    .as_deref()
                    .is_none_or(|sort| sort.trim().is_empty());
                if quality_first {
                    let resolution = if short_edge { "res" } else { "height" };
                    let container_sort = match container {
                        "mp4" if !options.advanced.prefer_free_formats => ",ext:mp4:m4a",
                        "webm" => ",ext:webm:webm",
                        _ => "",
                    };
                    command.arg(format!("--format-sort={resolution}{container_sort}"));
                }
                let choose = |audio_filter: Option<&str>| {
                    filters
                        .iter()
                        .map(|filter| {
                            video_format_options(options, &cap, audio_filter, filter, quality_first)
                        })
                        .collect::<Vec<_>>()
                        .join("/")
                };
                let default = choose(None);
                let with_sound = match options.active_audio_preference() {
                    Some(preference) => preference.select(&default, |filter| choose(Some(filter))),
                    None => default,
                };
                if !options.allows_silent_video() {
                    return with_sound;
                }
                let silent = filters
                    .iter()
                    .map(|filter| silent_video_format_options(options, &cap, filter, quality_first))
                    .collect::<Vec<_>>()
                    .join("/");
                format!("{with_sound}/{silent}")
            },
            str::to_owned,
        );
        resources.extend(hls_sections::set_format(
            command,
            &format,
            &options.hls_sections,
        )?);
        if container == "webm" {
            command.args([
                "--merge-output-format",
                "webm/mkv",
                "--recode-video",
                "webm",
            ]);
        } else if options.edit_compatible_mp4 {
            command.args([
                "--merge-output-format",
                "mp4/mkv",
                "--remux-video",
                "mp4>mp4/mkv",
            ]);
        } else if container == "mov" {
            let staging_format = if options.advanced.embed_subtitles {
                "mkv"
            } else {
                "mov>mov/mkv"
            };
            command.args([
                "--merge-output-format",
                "mkv",
                "--remux-video",
                staging_format,
            ]);
        } else if container != VIDEO_CONTAINER {
            command.args([
                "--merge-output-format",
                container,
                "--remux-video",
                container,
            ]);
        }
    } else if options.mode == Mode::Audio {
        let format = options.advanced.format_selector().map_or_else(
            || {
                options.active_audio_preference().map_or_else(
                    || "ba/b".into(),
                    |preference| preference.select("ba/b", |filter| format!("ba{filter}/b{filter}")),
                )
            },
            str::to_owned,
        );
        resources.extend(hls_sections::set_format(
            command,
            &format,
            &options.hls_sections,
        )?);
        let audio = crate::model::audio_formats::Format::find(&options.audio_format)
            .ok_or("无法识别音频导出格式")?;
        let rate = audio.rate(options.bitrate, options.audio_quality)?;
        if options.renders_audio() {
            command.args(audio.metadata_arguments(options.advanced.embed_metadata));
        } else {
            command.args(audio.arguments(rate, options.advanced.embed_metadata));
        }
    } else if transcribe_fallback {
        command.args(["-f", "ba/b", "--extract-audio", "--audio-format", "wav"]);
    } else {
        command.arg("--skip-download");
    }
    Ok(resources)
}

fn video_preference_filters(options: &DownloadOptions) -> Vec<String> {
    let split = |preference: Option<(String, bool)>| match preference {
        Some((filter, true)) => (filter, String::new()),
        Some((filter, false)) => (String::new(), filter),
        None => (String::new(), String::new()),
    };
    let (required_codec, codec) = split(
        options
            .active_video_codec_preference()
            .map(|preference| (preference.codec.filter(), preference.required)),
    );
    let (required_picture, picture) = split(
        options
            .active_video_picture_preference()
            .map(|preference| (preference.filter(), preference.required)),
    );
    let base = required_codec + &required_picture;
    let mut filters = Vec::with_capacity(4);
    // Audio filters take priority. Within each choice, prefer picture specs, then codec.
    for suffix in [picture.clone() + &codec, picture, codec, String::new()] {
        let filter = base.clone() + &suffix;
        if !filters.contains(&filter) {
            filters.push(filter);
        }
    }
    filters
}

const MP4_COPY_VIDEO_FILTER: &str = "[vcodec!~=?'(?i)^(vp0?8x?|theora)([.]|$)']";

fn video_format_options(
    options: &DownloadOptions,
    cap: &str,
    audio_filter: Option<&str>,
    filters: &str,
    quality_first: bool,
) -> String {
    // A muxed video selected by bv* would keep its existing audio and discard
    // the preferred detached track. Pair a video-only format with the matching audio.
    let video = if audio_filter.is_some() { "bv" } else { "bv*" };
    let audio_filter = audio_filter.unwrap_or_default();
    let generic = |guard: &str| {
        format!("{video}{cap}{filters}{guard}+ba{audio_filter}/b{cap}{filters}{guard}{audio_filter}")
    };
    let container = options.container.as_str();
    if quality_first {
        if container == "mp4" && !options.edit_compatible_mp4 {
            // Common VP8 and Theora sources cannot be copied into MP4. Keep the
            // unfiltered choice as a fallback for existing sources and explicit preferences.
            let copy_candidates = generic(MP4_COPY_VIDEO_FILTER);
            return format!("{copy_candidates}/{}", generic(""));
        }
        return generic("");
    }
    let audio_extension = match container {
        "mp4" => "m4a",
        "webm" => "webm",
        _ => return generic(""),
    };
    format!(
        "{video}{cap}{filters}[ext={container}]+ba[ext={audio_extension}]{audio_filter}/b{cap}{filters}[ext={container}]{audio_filter}/{}",
        generic(""),
    )
}

fn silent_video_format_options(
    options: &DownloadOptions,
    cap: &str,
    filters: &str,
    quality_first: bool,
) -> String {
    let video = format!("bv{cap}{filters}");
    match (quality_first, options.container.as_str()) {
        (true, "mp4") if !options.edit_compatible_mp4 => {
            format!("{video}{MP4_COPY_VIDEO_FILTER}/{video}")
        }
        (false, container @ ("mp4" | "webm")) => format!("{video}[ext={container}]/{video}"),
        _ => video,
    }
}

fn unavailable_preferred_format(options: &DownloadOptions, message: &str) -> Option<&'static str> {
    if !message
        .to_ascii_lowercase()
        .contains("requested format is not available")
    {
        return None;
    }
    let audio = options
        .active_audio_preference()
        .is_some_and(|preference| preference.fallback == AudioFallback::Required);
    let video = options
        .active_video_codec_preference()
        .is_some_and(|preference| preference.required);
    if options
        .active_video_picture_preference()
        .is_some_and(|preference| preference.required)
    {
        return Some(if video || audio {
            video_picture::COMBINED_UNAVAILABLE
        } else {
            video_picture::UNAVAILABLE
        });
    }
    match (video, audio) {
        (true, true) => Some(VIDEO_AND_AUDIO_UNAVAILABLE),
        (true, false) => Some(VIDEO_CODEC_UNAVAILABLE),
        (false, true) => Some(AUDIO_PREFERENCE_UNAVAILABLE),
        (false, false)
            if options.wants_video()
                && options.advanced.format_selector().is_none()
                && options.quality_basis == QualityBasis::ShortEdge
                && options.quality.is_some() =>
        {
            Some(video_picture::QUALITY_CAP_UNAVAILABLE)
        }
        (false, false) => None,
    }
}

fn add_clip_arguments(command: &mut Command, ranges: &[clips::ClipRange], fast: bool) {
    for clip in ranges {
        command.arg("--download-sections").arg(clip.argument());
    }
    if !ranges.is_empty() && !fast {
        command.arg("--force-keyframes-at-cuts");
    }
}

async fn read_lines(
    input: impl AsyncRead + Unpin,
    sender: mpsc::Sender<String>,
    split_wait_progress: bool,
) {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    loop {
        let Ok(chunk) = input.fill_buf().await else { return };
        if chunk.is_empty() {
            break;
        }
        // yt-dlp renders in-place waiting progress with carriage returns.
        let delimiter = chunk
            .iter()
            .position(|&byte| byte == b'\n' || (split_wait_progress && byte == b'\r'));
        let length = delimiter.unwrap_or(chunk.len());
        line.extend_from_slice(&chunk[..length]);
        input.consume(length + usize::from(delimiter.is_some()));
        if delimiter.is_some() {
            let text = String::from_utf8_lossy(&line);
            if !text.trim().is_empty() && sender.send(text.trim().to_owned()).await.is_err() {
                return;
            }
            line.clear();
        }
    }
    let text = String::from_utf8_lossy(&line);
    if !text.trim().is_empty() {
        let _ = sender.send(text.trim().to_owned()).await;
    }
}

async fn terminate(child: &mut Child, pid: Option<u32>) {
    if let Some(pid) = pid {
        #[cfg(unix)]
        // yt-dlp and its FFmpeg subprocesses occupy a dedicated process group.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let taskkill = std::env::var_os("SystemRoot")
                .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
                .unwrap_or_else(|| PathBuf::from("taskkill.exe"));
            let _ = Command::new(taskkill)
                .creation_flags(0x08000000)
                .args(["/T", "/F", "/PID", &pid.to_string()])
                .output()
                .await;
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

static PROBE_HTTP_STATUS: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)\bHTTP(?:/\d(?:\.\d)?| Error| Status(?: Code)?)?[ :]+([45]\d\d)\b")
        .expect("probe HTTP status pattern")
});
static PROBE_URL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)\b(?:https?|socks(?:4a?|5h?))://[^\s<>"'`]+"#)
        .expect("probe URL pattern")
});

const YOUTUBE_PROBE_THROTTLED: &str = "YouTube 限制了这次解析请求（HTTP 429）。用同一网络在浏览器打开视频。如遇安全验证，完成后可在「设置 → 网络与登录」选择该浏览器或导入 Cookies。请在等待结束后重试。";
const YOUTUBE_DOWNLOAD_THROTTLED: &str = "YouTube 限制了这次下载请求（HTTP 429）。若浏览器要求安全验证，请完成后在「设置 → 网络与登录」配置该浏览器的 Cookies，再重试。";

pub(crate) fn probe_http_status(message: &str) -> Option<u16> {
    let safe = PROBE_URL.replace_all(message, "");
    PROBE_HTTP_STATUS.captures(&safe)?[1].parse().ok()
}

fn note_download_network_failure(message: &str, update: &impl Fn(Update)) {
    let message = PROBE_URL.replace_all(message, "[链接]");
    if let Some(reason) = crate::diagnostics::network_retry_reason(&message) {
        update(Update::NetworkFailure(reason));
    }
}

fn youtube_throttle_fallout(message: &str) -> bool {
    let text = message.to_ascii_lowercase();
    probe_http_status(message) == Some(429)
        || [
            "not a bot",
            "requested format is not available",
            "no video formats",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}

fn parse_probe_output(
    target: &str,
    kind: &Probe,
    successful: bool,
    stdout: &[u8],
    stderr: &str,
    connection: &PreparedConnection,
) -> Result<Probed, String> {
    let document = serde_json::from_slice::<Value>(stdout)
        .ok()
        .filter(Value::is_object);
    let has_entries = document
        .as_ref()
        .and_then(|document| document["entries"].as_array())
        .is_some_and(|entries| entries.iter().any(Value::is_object));
    let error = stderr
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("ERROR:"))
        .map(str::trim);
    let rate_limited =
        component_messages(stderr).any(|message| probe_http_status(message) == Some(429));
    let netrc_warning =
        component_messages(stderr).find_map(|message| connection.netrc_parse_hint(message));
    let site_hint = probe_site_hint(target, stderr, error);
    let hint = if rate_limited {
        site_hint
    } else {
        netrc_warning.or(site_hint)
    };
    let friendly_detail = |message: &str| {
        let redacted = connection.redact(message);
        let safe = PROBE_URL.replace_all(&redacted, "[链接]");
        let detail: String = safe.chars().take(600).collect();
        friendly_error(&detail)
    };
    let warning = if successful {
        let has_media = document.as_ref().is_some_and(|document| {
            document["formats"].as_array().is_some_and(|formats| {
                formats
                    .iter()
                    .any(|format| field(format, "format_id").is_some() && !is_storyboard(format))
            }) || (!is_storyboard(document) && field(document, "url").and_then(web_url).is_some())
                || ["subtitles", "automatic_captions"].into_iter().any(|key| {
                    document[key]
                        .as_object()
                        .is_some_and(|tracks| !tracks.is_empty())
                })
        });
        // With --ignore-no-formats-error, yt-dlp can report a restriction yet exit
        // successfully with placeholder metadata and no playable tracks.
        if !has_entries && !has_media {
            if let Some(hint) = hint {
                return Err(hint.to_owned());
            }
            let connection_error = |message| {
                let detail = friendly_detail(message);
                crate::diagnostics::website_recovery(&detail)
                    .is_some()
                    .then_some(detail)
            };
            let connection_failure = match error {
                Some(message) => connection_error(message),
                None => component_messages(stderr).rev().find_map(connection_error),
            };
            if let Some(message) = connection_failure {
                return Err(message);
            }
        }
        netrc_warning.map(str::to_owned)
    } else {
        let error = hint.map_or_else(
            || friendly_detail(error.unwrap_or("无法解析此链接")),
            str::to_owned,
        );
        if !matches!(kind, Probe::Playlist(_)) || !has_entries {
            return Err(error);
        }
        Some(error)
    };
    Ok(Probed {
        document: document.ok_or("下载组件返回了无法读取的媒体信息")?,
        warning,
        rate_limited,
    })
}

fn component_messages(stderr: &str) -> impl DoubleEndedIterator<Item = &str> + Clone {
    stderr.lines().filter_map(|line| {
        line.strip_prefix("ERROR:")
            .or_else(|| line.strip_prefix("WARNING:"))
    })
}

fn throttled_probe_hint(target: &str) -> &'static str {
    if is_youtube_probe(target) {
        YOUTUBE_PROBE_THROTTLED
    } else {
        "网站限制请求频率（HTTP 429）。请稍后重试。"
    }
}

fn probe_site_hint(target: &str, stderr: &str, error: Option<&str>) -> Option<&'static str> {
    let messages = component_messages(stderr).rev();
    if is_youtube_probe(target)
        && error.is_none_or(youtube_throttle_fallout)
        && messages
            .clone()
            .any(|message| probe_http_status(message) == Some(429))
    {
        return Some(YOUTUBE_PROBE_THROTTLED);
    }
    match error
        .and_then(probe_http_status)
        .or_else(|| messages.clone().find_map(probe_http_status))
    {
        Some(429) => return Some(throttled_probe_hint(target)),
        Some(412) if is_bilibili_probe(target) => return Some(BILIBILI_PROBE_BLOCKED),
        _ => {}
    }
    if let Some(hint) = error
        .into_iter()
        .chain(messages.clone())
        .find_map(crate::video_password::hint)
    {
        return Some(hint);
    }
    for message in error.into_iter().chain(messages) {
        let text = PROBE_URL.replace_all(message, "").to_ascii_lowercase();
        if text.contains("request is blocked by server (412)") && is_bilibili_probe(target) {
            return Some(BILIBILI_PROBE_BLOCKED);
        }
        let bilibili_creator_code = if text.contains("request is rejected by server (352)") {
            Some("哔哩哔哩拒绝了这次投稿列表请求（站点代码 352）。")
        } else if text.contains("request is blocked by server (401)") {
            Some("哔哩哔哩拒绝了这次投稿列表请求（站点代码 401）。")
        } else {
            None
        };
        if bilibili_creator_code.is_some()
            && web_url(target)
                .as_ref()
                .and_then(bilibili_creator_id)
                .is_some()
        {
            return bilibili_creator_code;
        }
        if text.contains("unsupported url")
            && web_url(target).is_some_and(|url| is_douyin_creator(&url))
        {
            return Some("yt-dlp 暂不支持读取抖音博主主页的作品列表。");
        }
        if text.contains("fresh cookies") && is_douyin_probe(target) {
            return Some("已识别抖音视频。抖音需要当前浏览器的 Cookies，访客会话也可能有效。若浏览器能播放，可用 QuickDownload 扩展扫描网页媒体。要重新解析分享链接，请在「设置 → 网络与登录」选择浏览器或导入 Cookies 文件。");
        }
        if (text.contains("unsupported url") || text.contains("no video formats"))
            && wechat_channels::share(target).is_some()
        {
            return Some(wechat_channels::SETTINGS_NEEDED);
        }
        if text.contains("not a bot") {
            return Some("网站要求在浏览器完成安全验证。验证后可在「设置 → 网络与登录」选择该浏览器，再重新解析。");
        }
        if text.contains("logged-in") || text.contains("logged in") {
            return Some("网站要求登录。请在网站确认内容可访问，再检查「设置 → 网络与登录」。");
        }
    }
    None
}

const BILIBILI_PROBE_BLOCKED: &str =
    "哔哩哔哩拒绝了这次解析请求（HTTP 412）。请稍后重试，或在网站上确认内容可访问。";

fn is_douyin_creator(url: &url::Url) -> bool {
    url.port().is_none()
        && matches!(url.host_str(), Some("douyin.com" | "www.douyin.com"))
        && url.path().strip_prefix("/user/").is_some_and(|id| {
            let id = id.strip_suffix('/').unwrap_or(id);
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
        && !url
            .query_pairs()
            .any(|(key, _)| matches!(key.as_ref(), "modal_id" | "aweme_id"))
}

fn is_youtube_probe(target: &str) -> bool {
    target.starts_with("ytsearch")
        || web_url(target).is_some_and(|url| {
            url.host_str().is_some_and(|host| {
                matches!(host, "youtube.com" | "youtu.be" | "youtube-nocookie.com")
                    || host.ends_with(".youtube.com")
                    || host.ends_with(".youtube-nocookie.com")
            })
        })
}

fn is_douyin_probe(target: &str) -> bool {
    web_url(target).is_some_and(|url| {
        matches!(
            url.host_str(),
            Some("douyin.com" | "www.douyin.com" | "v.douyin.com")
        )
    })
}

fn is_bilibili_probe(target: &str) -> bool {
    target.starts_with("bilisearch")
        || web_url(target).is_some_and(|url| {
            url.host_str().is_some_and(|host| {
                matches!(host, "bilibili.com" | "b23.tv") || host.ends_with(".bilibili.com")
            })
        })
}

fn friendly_error(error: &str) -> String {
    let text = error.to_ascii_lowercase();
    let hint =
        if text.contains("sign in") || text.contains("log in") || text.contains("login required") {
            "网站要求登录。可在「设置 → 网络与登录」选择可访问此内容的浏览器或 Cookies 文件。"
        } else if text.contains("cookies") && (text.contains("decrypt") || text.contains("copy")) {
            "无法读取浏览器登录状态。请检查浏览器权限、配置名称，或改用 Cookies 文件。"
        } else if let Some(hint) = crate::diagnostics::website_recovery_hint(error) {
            hint
        } else if text.contains("unsupported url") {
            "这个链接没有识别到可下载的媒体。请使用视频详情页的链接。"
        } else {
            return error.to_owned();
        };
    format!("{hint}\n{error}")
}

fn set_media_target(command: &mut Command, playlist_index: Option<u32>) {
    if let Some(index) = playlist_index {
        command.args([
            "--yes-playlist",
            "--no-write-playlist-metafiles",
            "--playlist-items",
            &index.to_string(),
        ]);
    } else {
        command.arg("--no-playlist");
    }
}

fn field<'a>(document: &'a Value, key: &str) -> Option<&'a str> {
    document
        .get(key)?
        .as_str()
        .filter(|value| !value.is_empty())
}

fn load_media_document(
    command: &mut Command,
    document: &Value,
    source: &str,
) -> Result<tempfile::NamedTempFile, String> {
    let mut file =
        tempfile::NamedTempFile::new().map_err(|_| format!("无法准备{source}播放数据"))?;
    serde_json::to_writer(file.as_file_mut(), document)
        .map_err(|_| format!("无法写入{source}播放数据"))?;
    command.arg("--load-info-json").arg(file.path());
    Ok(file)
}

fn source_name(document: &Value, url: &str) -> String {
    if wechat_channels::share(url).is_some()
        || wechat_channels::is_playback_link(url)
        || wechat_channels::media_host(url)
    {
        return wechat_channels::SOURCE.into();
    }
    let source = field(document, "extractor_key").or_else(|| field(document, "ie_key"));
    match source {
        Some(name) if name.starts_with("Youtube") => "YouTube".into(),
        Some(name) if name.to_ascii_lowercase().starts_with("bilibili") => BILIBILI_SOURCE.into(),
        Some("Twitter") => "X".into(),
        Some(name) if name != "Generic" => name.to_owned(),
        _ => web_url(url)
            .and_then(|url| {
                url.host_str()
                    .map(|host| host.trim_start_matches("www.").to_owned())
            })
            .unwrap_or_else(|| "媒体链接".into()),
    }
}

fn add_analysis_item(
    items: &mut Vec<MediaItem>,
    seen: &mut BTreeMap<String, usize>,
    item: MediaItem,
) -> bool {
    match seen.entry(item.identity()) {
        std::collections::btree_map::Entry::Occupied(entry) => {
            let times = &mut items[*entry.get()].link_times;
            for time in item.link_times {
                if times.len() < clips::MAX_RANGES && !times.contains(&time) {
                    times.push(time);
                }
            }
            false
        }
        std::collections::btree_map::Entry::Vacant(entry) => {
            entry.insert(items.len());
            items.push(item);
            true
        }
    }
}

fn media_from_json(
    document: &Value,
    input: Option<&str>,
    source: Option<&str>,
) -> Option<MediaItem> {
    let mut url = ["webpage_url", "original_url"]
        .iter()
        .filter_map(|key| field(document, key))
        .chain(input)
        .chain((input.is_none()).then(|| field(document, "url")).flatten())
        .find_map(web_url)?;
    let link_time = input.and_then(|input| {
        let original = web_url(input)?;
        let fragment_time = original.fragment().and_then(clips::LinkTime::from_fragment);
        fragment_time.or_else(|| {
            clips::LinkTime::new(
                document["start_time"].as_f64(),
                document["end_time"].as_f64(),
            )
        })
    });
    // Remove a standalone temporal fragment from the canonical URL so different
    // ranges of the same resource can be offered together.
    if link_time.is_some()
        && url.fragment().is_some_and(|fragment| {
            !fragment.contains('&') && clips::LinkTime::from_fragment(fragment).is_some()
        })
    {
        url.set_fragment(None);
    }
    let mut item = media_with_url(document, url.to_string(), source, input.is_none(), None);
    item.link_times.extend(link_time);
    Some(item)
}

fn bilibili_item_id(url: &url::Url) -> Option<&str> {
    if url.port().is_some() || !matches!(url.host_str(), Some("bilibili.com" | "www.bilibili.com"))
    {
        return None;
    }
    url.path()
        .strip_prefix("/video/")
        .or_else(|| url.path().strip_prefix("/cheese/play/"))
        .map(|id| id.trim_end_matches('/'))
        .filter(|id| {
            !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
}

pub(crate) fn bilibili_creator_id(url: &url::Url) -> Option<&str> {
    if url.host_str() != Some("space.bilibili.com") || url.port().is_some() {
        return None;
    }
    let path = url.path().strip_prefix('/')?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let (id, section) = path.split_once('/').unwrap_or((path, ""));
    (!id.is_empty()
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && matches!(section, "" | "video" | "upload/video"))
    .then_some(id)
}

fn bilibili_part_number(url: &url::Url) -> Option<u32> {
    bilibili_item_id(url)?;
    if !url.path().starts_with("/video/") {
        return None;
    }
    url.query_pairs()
        .find(|(key, _)| key == "p")
        .and_then(|(_, value)| value.parse::<u32>().ok())
        .filter(|&part| part > 0)
}

fn bilibili_search_label(input: &str, position: usize) -> String {
    web_url(input)
        .as_ref()
        .and_then(bilibili_item_id)
        .map_or_else(
            || format!("{BILIBILI_SOURCE} · 搜索结果 {position}"),
            |id| format!("{BILIBILI_SOURCE} · {id}"),
        )
}

struct PlaylistDocument<'a> {
    entries: &'a [Value],
    requested: Vec<u32>,
    source_url: url::Url,
    source: String,
    title: Option<String>,
    bilibili_identity: Option<(&'a str, &'a str)>,
    parent_urls: Vec<url::Url>,
}

impl<'a> PlaylistDocument<'a> {
    fn from_json(document: &'a Value, input: &str) -> Option<Self> {
        let entries = match document["entries"].as_array() {
            Some(entries) => entries.as_slice(),
            None if matches!(document["_type"].as_str(), Some("playlist" | "multi_video")) => &[],
            None => return None,
        };
        let source_url = web_url(input)?;
        let mut parent_urls = vec![source_url.clone()];
        parent_urls.extend(
            ["webpage_url", "original_url"]
                .into_iter()
                .filter_map(|key| field(document, key).and_then(web_url)),
        );
        let requested = document["requested_entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(playlist_position)
            .collect();
        let mut title = field(document, "title").and_then(|title| format_label(title, 300));
        if let Some(id) = bilibili_creator_id(&source_url) {
            if title.as_deref().is_none_or(|title| title == id) {
                title = Some(format!("B 站 UP 主 {id} · 投稿视频"));
            }
        }
        Some(Self {
            entries,
            requested,
            source_url,
            source: source_name(document, input),
            title,
            bilibili_identity: (field(document, "extractor_key") == Some("BiliBili"))
                .then(|| field(document, "id").zip(field(document, "title")))
                .flatten(),
            parent_urls,
        })
    }

    fn media(&self, entry: &Value, position: u32) -> Option<MediaItem> {
        if !entry.is_object() || entry["entries"].is_array() {
            return None;
        }
        // Embedded items sharing a page URL can require the original extraction context.
        let url = ["webpage_url", "original_url"]
            .into_iter()
            .filter_map(|key| field(entry, key).and_then(web_url))
            .chain(
                (entry["formats"].is_null()
                    || matches!(entry["_type"].as_str(), Some("url" | "url_transparent")))
                .then(|| field(entry, "url").and_then(web_url))
                .flatten(),
            )
            .find(|url| !self.parent_urls.contains(url));
        let part_title = self.bilibili_identity.and_then(|(id, title)| {
            let url = url.as_ref()?;
            (bilibili_item_id(url)? == id).then_some((title, bilibili_part_number(url)?))
        });
        let (url, playlist_index) = match url {
            Some(url) => (url.to_string(), None),
            None => (self.source_url.to_string(), Some(position)),
        };
        let mut item = media_with_url(entry, url, Some(&self.source), true, playlist_index);
        if let (Some((title, part)), true) = (part_title, item.title == UNTITLED_MEDIA) {
            let suffix = format!(" · P{part}");
            let prefix: String = title.chars().take(300 - suffix.chars().count()).collect();
            item.title = prefix + &suffix;
        } else if let Some(id) = web_url(&item.url)
            .as_ref()
            .and_then(bilibili_item_id)
            .filter(|_| {
                item.title == UNTITLED_MEDIA && bilibili_creator_id(&self.source_url).is_some()
            })
        {
            item.title = format!("B 站视频 · {id}");
        }
        item.source_index = Some(position);
        item.playlist_title = self.title.clone().or(item.playlist_title);
        Some(item)
    }
}

fn playlist_position(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?)
        .ok()
        .filter(|position| *position > 0)
}

fn playlist_total(document: &Value, last_position: u32, entries_empty: bool) -> Option<u32> {
    document["playlist_count"]
        .as_u64()
        .and_then(|count| u32::try_from(count).ok())
        .filter(|count| *count >= last_position || entries_empty)
}

fn playlist_from_json(
    document: &Value,
    input: &str,
    range: PlaylistRange,
    interrupted: bool,
) -> Option<PlaylistPage> {
    let playlist = PlaylistDocument::from_json(document, input)?;
    let mut last_position = playlist
        .requested
        .iter()
        .copied()
        .max()
        .unwrap_or(range.start - 1);
    let mut reported_positions: BTreeSet<_> = playlist
        .requested
        .iter()
        .copied()
        .filter(|position| (range.start..=range.end).contains(position))
        .collect();
    let mut items = Vec::new();
    for (offset, entry) in playlist.entries.iter().enumerate() {
        let position = playlist_position(&entry["playlist_index"])
            .or_else(|| playlist.requested.get(offset).copied())
            .unwrap_or_else(|| range.start.saturating_add(offset as u32));
        last_position = last_position.max(position);
        if !(range.start..=range.end).contains(&position) {
            continue;
        }
        reported_positions.insert(position);
        items.extend(playlist.media(entry, position));
    }

    let total = playlist_total(document, last_position, playlist.entries.is_empty());
    let end = if interrupted {
        last_position.min(range.end)
    } else {
        total.unwrap_or(last_position).min(range.end)
    };
    let may_continue = if interrupted {
        total.is_none_or(|count| end < count)
    } else {
        last_position > range.end || total.is_some_and(|count| count > range.end)
    };
    let next_start = (may_continue && end < u32::MAX - 1).then_some(end + 1);
    let unavailable = reported_positions.len().saturating_sub(items.len());
    let mut warnings = Vec::new();
    if items.is_empty() {
        let warning = if end < range.start && range.start > 1 {
            format!("列表中没有第 {} 项", range.start)
        } else {
            format!(
                "第 {} 至 {} 项没有可下载的条目",
                range.start,
                end.max(range.start)
            )
        };
        warnings.push(warning);
    } else if unavailable > 0 {
        warnings.push(format!("本段有 {unavailable} 项暂时无法解析"));
    }
    Some(PlaylistPage {
        result: Analysis { items, warnings },
        interrupted,
        playlist: PlaylistPageInfo {
            source_url: playlist.source_url.to_string(),
            title: playlist.title.unwrap_or_else(|| "播放列表".into()),
            start: range.start,
            end,
            total,
            next_start,
            rate_limited_until: None,
            members: Vec::new(),
            author: ["uploader", "channel", "creator"]
                .into_iter()
                .find_map(|field_name| {
                    field(document, field_name).and_then(|text| format_label(text, 240))
                }),
            description: field(document, "description").and_then(|text| {
                let text = text.trim();
                (!text.is_empty()).then(|| text.chars().take(8_000).collect())
            }),
        },
    })
}

fn playlist_selection_from_json(
    document: &Value,
    input: &str,
    selection: &PlaylistSelection,
) -> Result<Option<PlaylistSelectionResult>, String> {
    let Some(playlist) = PlaylistDocument::from_json(document, input) else {
        return Ok(None);
    };
    let selected = selection.positions();
    let observed = playlist
        .entries
        .iter()
        .filter_map(|entry| playlist_position(&entry["playlist_index"]))
        .chain(playlist.requested.iter().copied())
        .max()
        .unwrap_or(0);
    let total = playlist_total(document, observed, playlist.entries.is_empty());
    if let (Some(expected), Some(actual)) = (selection.expected_total(), total) {
        if expected != actual {
            return Err(format!(
                "播放列表总数已变为 {actual} 项，请重新解析链接后再使用负数或倒序"
            ));
        }
    }
    // Some extractors omit item indices. Use positional metadata only when it aligns
    // with every returned entry and any explicit index agrees with that mapping.
    let offsets = [playlist.requested.as_slice(), selected]
        .into_iter()
        .find(|positions| {
            positions.len() == playlist.entries.len()
                && playlist
                    .entries
                    .iter()
                    .zip(*positions)
                    .all(|(entry, index)| {
                        playlist_position(&entry["playlist_index"])
                            .is_none_or(|actual| actual == *index)
                    })
        })
        .unwrap_or_default();
    let mut by_position = BTreeMap::new();
    for (offset, entry) in playlist.entries.iter().enumerate() {
        let Some(position) =
            playlist_position(&entry["playlist_index"]).or_else(|| offsets.get(offset).copied())
        else {
            continue;
        };
        if selected.contains(&position) {
            if let Some(item) = playlist.media(entry, position) {
                by_position.entry(position).or_insert(item);
            }
        }
    }
    let mut missing_indices = Vec::new();
    let items = selected
        .iter()
        .filter_map(|position| {
            let item = by_position.remove(position);
            if item.is_none() {
                missing_indices.push(*position);
            }
            item
        })
        .collect();
    Ok(Some(PlaylistSelectionResult {
        result: Analysis {
            items,
            warnings: Vec::new(),
        },
        selected_count: selected.len(),
        missing_indices,
        total,
    }))
}

fn media_with_url(
    document: &Value,
    url: String,
    source: Option<&str>,
    in_playlist: bool,
    playlist_index: Option<u32>,
) -> MediaItem {
    let mut heights = BTreeSet::new();
    if let Some(formats) = document.get("formats").and_then(Value::as_array) {
        for format in formats {
            if field(format, "vcodec") != Some("none") {
                if let Some(height) = format.get("height").and_then(Value::as_u64) {
                    if (144..=16384).contains(&height) {
                        heights.insert(height as u32);
                    }
                }
            }
        }
    }
    let mut thumbnails = crate::cover_preview::media_candidates(document).into_iter();
    let formats: Vec<Format> = document["formats"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .filter_map(raw_format)
        .take(140)
        .collect();
    let orientation = (!is_storyboard(document) && field(document, "vcodec") != Some("none"))
        .then(|| {
            video_picture::Orientation::from_dimensions(
                dimension(document, "width"),
                dimension(document, "height"),
            )
        })
        .flatten()
        .or_else(|| video_picture::Orientation::from_formats(&formats));
    let chapters = crate::chapter_export::source_chapters(document);
    let is_flat = in_playlist && document["formats"].is_null();
    let replay_chat = (!is_flat
        && site_limits::site_for_url(&url).as_deref() == Some("youtube.com"))
    .then(|| crate::replay_chat::available(document));
    let count = |field: &str| {
        document[field]
            .as_u64()
            .filter(|&value| value <= MAX_SAFE_JSON_INTEGER)
    };
    let live_status = field(document, "live_status").or_else(|| {
        if document["is_live"].as_bool() == Some(true) {
            Some("is_live")
        } else if document["was_live"].as_bool() == Some(true) {
            Some("was_live")
        } else {
            None
        }
    });
    let scheduled_live_at = document["release_timestamp"]
        .as_f64()
        .filter(|at| {
            live_status == Some("is_upcoming")
                && (1.0..=crate::queue::MAX_SCHEDULED_AT as f64).contains(at)
        })
        .map(|at| at.ceil() as u64);
    MediaItem {
        title: field(document, "title")
            .unwrap_or(UNTITLED_MEDIA)
            .chars()
            .take(300)
            .collect(),
        source: source.map_or_else(|| source_name(document, &url), str::to_owned),
        author: field(document, "uploader")
            .or_else(|| field(document, "channel"))
            .map(str::to_owned),
        source_description: field(document, "description")
            .filter(|description| !description.trim().is_empty())
            .map(Box::from),
        creator: field(document, "creator").map(str::to_owned),
        media_id: field(document, "id").map(|id| id.chars().take(240).collect()),
        archive_keys: if playlist_index.is_some() && document["formats"].is_null() {
            // A flat item addressed through its parent may still need to resolve its own ID.
            Vec::new()
        } else {
            archive::metadata_keys(document)
        },
        source_index: document["playlist_index"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .or(playlist_index),
        playlist_title: field(document, "playlist_title")
            .and_then(|title| format_label(title, 300)),
        duration: document["duration"].as_f64(),
        view_count: count("view_count"),
        like_count: count("like_count"),
        comment_count: count("comment_count"),
        license: field(document, "license").and_then(|license| format_label(license, 240)),
        availability: field(document, "availability").and_then(MediaAvailability::from_source),
        published_on: media_published_on(document),
        thumbnail: thumbnails.next(),
        thumbnail_alternatives: thumbnails.collect(),
        heights: heights.into_iter().rev().collect(),
        source_resolution: source_resolution(document),
        orientation,
        subtitles: subtitle_tracks(document),
        source_subtitle_match: None,
        is_flat,
        replay_chat,
        douyin_guest_playback: document["_qd_douyin_guest"].as_bool() == Some(true),
        formats,
        chapters,
        link_times: Vec::new(),
        live_status: live_status.map(str::to_owned),
        scheduled_live_at,
        url,
        playlist_index,
    }
}

pub(crate) fn media_published_on(document: &Value) -> Option<String> {
    source_publication_date(
        document,
        &["upload_date", "release_date"],
        &["timestamp", "release_timestamp"],
    )
}

pub(crate) fn source_publication_date(
    document: &Value,
    dates: &[&str],
    times: &[&str],
) -> Option<String> {
    dates
        .iter()
        .copied()
        .filter_map(|key| field(document, key))
        .find_map(|value| {
            let date = if value.len() == 8 && value.bytes().all(|byte| byte.is_ascii_digit()) {
                format!("{}-{}-{}", &value[..4], &value[4..6], &value[6..])
            } else {
                value.to_owned()
            };
            valid_iso_date(&date).then_some(date)
        })
        .or_else(|| {
            times
                .iter()
                .copied()
                .filter_map(|key| document[key].as_f64())
                .find_map(iso_date_from_timestamp)
        })
}

fn is_storyboard(document: &Value) -> bool {
    field(document, "ext") == Some("mhtml") || field(document, "protocol") == Some("mhtml")
}

fn dimension(document: &Value, key: &str) -> Option<u32> {
    document
        .get(key)?
        .as_u64()
        .and_then(|value| u32::try_from(value).ok())
}

fn source_resolution(document: &Value) -> Option<video_picture::SourceResolution> {
    let dimensions = |format: &Value| {
        let pixels = |key| dimension(format, key).filter(|&value| value > 0);
        (pixels("width"), pixels("height"))
    };
    let has_video = |format: &Value| {
        format.is_object() && !is_storyboard(format) && field(format, "vcodec") != Some("none")
    };
    let (width, height) = dimensions(document);
    if let Some(formats) = document["formats"]
        .as_array()
        .filter(|formats| formats.iter().any(Value::is_object))
    {
        let mut result = video_picture::SourceResolution {
            dimensions: None,
            short_edge_upper_bound: Some(0),
        };
        for format in formats.iter().filter(|format| has_video(format)) {
            let (width, height) = dimensions(format);
            result.include(width, height);
        }
        if has_video(document) && width.is_some() && height.is_some() {
            result.include(width, height);
        }
        return Some(result);
    }
    if has_video(document) && (width.is_some() || height.is_some()) {
        let mut result = video_picture::SourceResolution {
            dimensions: None,
            short_edge_upper_bound: None,
        };
        result.include(width, height);
        return Some(result);
    }
    None
}

fn raw_format(document: &Value) -> Option<Format> {
    if is_storyboard(document) {
        return None;
    }
    let id = field(document, "format_id")?;
    let exact_size = document["filesize"].as_u64();
    let size = exact_size.or_else(|| document["filesize_approx"].as_u64());
    Some(Format {
        id: id.chars().take(100).collect(),
        extension: field(document, "ext")
            .unwrap_or_default()
            .chars()
            .take(20)
            .collect(),
        width: dimension(document, "width"),
        height: dimension(document, "height"),
        fps: document["fps"].as_f64().filter(|value| *value > 0.0),
        dynamic_range: field(document, "dynamic_range")
            .and_then(video_picture::dynamic_range)
            .map(str::to_owned),
        video_codec: field(document, "vcodec").map(str::to_owned),
        audio_codec: field(document, "acodec").map(str::to_owned),
        language: field(document, "language").map(str::to_owned),
        format_note: field(document, "format_note").and_then(|value| format_label(value, 120)),
        audio_bitrate: document["abr"].as_f64().filter(|value| *value > 0.0),
        audio_channels: dimension(document, "audio_channels").filter(|value| *value > 0),
        size,
        approximate: size.is_some() && exact_size.is_none(),
        protocol: field(document, "protocol").map(str::to_owned),
    })
}

pub(crate) fn format_label(value: &str, max_chars: usize) -> Option<String> {
    let label: String = value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect();
    (!label.is_empty()).then_some(label)
}

impl Tools {
    async fn probe_subtitle_tracks(
        &self,
        item: &MediaItem,
        connection: &Connection,
        retry: Option<crate::connection::ExtractorRetry>,
        source_filter: Option<&source_subtitles::Rule>,
    ) -> Result<SubtitleProbe, String> {
        if source_filter.is_none() && (!item.is_flat || !item.subtitles.is_empty()) {
            return Ok(SubtitleProbe {
                tracks: item.subtitles.clone(),
                rate_limited: false,
                source_matches: true,
            });
        }
        let kind = if source_filter.is_some() {
            Probe::SubtitleMetadata(item.playlist_index)
        } else {
            Probe::Media(item.playlist_index)
        };
        let result = self
            .probe_with_retry(&item.url, kind, connection, retry)
            .await?;
        let entry = result.document["entries"]
            .as_array()
            .and_then(|entries| entries.iter().find(|entry| !entry.is_null()))
            .unwrap_or(&result.document);
        Ok(SubtitleProbe {
            tracks: subtitle_tracks(entry),
            rate_limited: result.rate_limited,
            source_matches: source_filter.is_none_or(|rule| rule.matches(entry)),
        })
    }
}

fn subtitle_tracks(document: &Value) -> Vec<Subtitle> {
    let mut tracks = Vec::new();
    let mut seen = BTreeSet::new();
    for (key, automatic) in [("subtitles", false), ("automatic_captions", true)] {
        if let Some(languages) = document[key].as_object() {
            for (id, formats) in languages {
                let Some(formats) = formats.as_array().filter(|formats| !formats.is_empty()) else {
                    continue;
                };
                if id == "live_chat" || !seen.insert(id) {
                    continue;
                }
                let label = formats
                    .iter()
                    .find_map(|format| field(format, "name"))
                    .unwrap_or(id);
                let extensions = formats
                    .iter()
                    .filter_map(|format| field(format, "ext"))
                    .filter_map(crate::subtitle_formats::source_extension)
                    .collect::<BTreeSet<_>>();
                tracks.push(Subtitle {
                    id: id.clone(),
                    label: label.into(),
                    automatic,
                    formats: extensions.into_iter().take(24).collect(),
                });
            }
        }
    }
    tracks.sort_by_key(|track| {
        let preferred = match track.id.as_str() {
            "zh" | "zh-Hans" | "zh-CN" | "ai-zh" => 0,
            "en-orig" | "en" | "en-US" => 1,
            _ if track.id.ends_with("-orig") => 2,
            _ => 3,
        };
        (track.automatic, preferred)
    });
    tracks
}

fn subtitle_arguments(
    tracks: &[&Subtitle],
    all_manual: bool,
    format: &str,
    source_formats: &[String],
    can_convert: bool,
    embed: bool,
    save_sidecars: bool,
) -> Result<Vec<String>, String> {
    let mut args = Vec::new();
    let has_manual = tracks.iter().any(|track| !track.automatic);
    // yt-dlp keeps embedded sidecars only with --write-subs. Automatic tracks in
    // subtitle_tracks never have a manual track with the same exact language ID.
    if has_manual || (embed && save_sidecars) {
        args.push("--write-subs".into());
    }
    if tracks.iter().any(|track| track.automatic) {
        args.push("--write-auto-subs".into());
    }
    if embed && !save_sidecars {
        args.extend(["--compat-options".into(), "no-keep-subs".into()]);
    }
    let langs = if all_manual {
        "all,-^live_chat$".to_string()
    } else {
        tracks
            .iter()
            .map(|track| {
                let language = regex::escape(&track.id).replace(',', r"\x2c");
                format!(r"\A{language}\Z")
            })
            .collect::<Vec<_>>()
            .join(",")
    };
    args.extend(["--sub-langs".into(), langs, "--sub-format".into()]);
    if format == crate::subtitle_formats::ORIGINAL {
        let mut preference = crate::subtitle_formats::normalize_source_formats(source_formats)?;
        preference.push("best".into());
        args.push(preference.join("/"));
    } else if can_convert {
        args.extend([
            format!("{format}/best"),
            "--convert-subs".into(),
            format.into(),
        ]);
    } else {
        args.push(format.into());
    }
    Ok(args)
}

pub fn staging_dir(task: &Task) -> PathBuf {
    let folder = task.staging_folder.as_deref().filter(|name| {
        name.strip_prefix("move-").is_some_and(|key| {
            (12..=32).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
    });
    Path::new(&task.destination)
        .join(".quickdownload")
        .join(folder.unwrap_or(&task.id))
}

pub(crate) fn prepare_staging_directory(task: &Task, staging: &Path) -> Result<(), String> {
    if !task.require_existing_destination {
        return crate::output_folders::create_destination(staging)
            .map_err(|error| format!("无法创建下载目录。{error}"));
    }
    if crate::output_folders::DestinationCheck::for_task(task)
        .is_some_and(|check| !check.available())
    {
        return Err(crate::output_folders::DESTINATION_UNAVAILABLE.into());
    }
    // Create only the two staging levels under the chosen directory.
    // A disconnected volume must never be recreated as a local path.
    for path in [staging.parent().expect("task staging root"), staging] {
        match fs::create_dir(path) {
            Ok(()) => {}
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(crate::output_folders::DESTINATION_UNAVAILABLE.into());
            }
            Err(error) => return Err(format!("无法创建下载目录。{error}")),
        }
    }
    Ok(())
}

pub fn safe_component(value: &str) -> String {
    safe_component_limited(value, 120)
}

pub(crate) fn safe_component_limited(value: &str, max_bytes: usize) -> String {
    let mut name = String::new();
    for character in value.chars() {
        if name.len() + character.len_utf8() > max_bytes {
            break;
        }
        name.push(
            if character.is_control() || r#"<>:"/\|?*"#.contains(character) {
                '_'
            } else {
                character
            },
        );
    }
    let name = name.trim_matches(|character: char| character.is_whitespace() || character == '.');
    if name.is_empty() {
        return "媒体".into();
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ((stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.chars().count() == 4
        && stem.ends_with(|character: char| matches!(character, '1'..='9' | '¹' | '²' | '³')));
    if reserved {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

pub fn published_dir(task: &Task) -> PathBuf {
    if let Some(name) = crate::output_folders::stored_name(task) {
        return Path::new(&task.destination).join(name);
    }
    let name = safe_component(&task.item.title);
    let key = task.id.get(..8).unwrap_or(&task.id);
    Path::new(&task.destination).join(format!("{name} [{key}]"))
}

fn output_files(directory: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(fs::read_dir(directory)
        .map_err(|error| format!("无法读取成品目录。{error}"))?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != crate::pack_audio::JOURNAL)
        .filter(|entry| !crate::source_tracks::is_checkpoint(&entry.file_name()))
        .filter(|entry| !crate::output_folders::is_owner_marker(&entry.file_name()))
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| path.metadata().is_ok_and(|metadata| metadata.len() > 0))
        .collect())
}

fn finished_output_files(
    directory: &Path,
    options: &DownloadOptions,
) -> Result<Vec<PathBuf>, String> {
    use crate::output_inventory::{chapter_output_directory, editing_source_directory};

    let chapters = if options.advanced.split_chapters {
        chapter_output_directory(directory)?
    } else {
        None
    };
    let mut files = Vec::new();
    for parent in std::iter::once(directory).chain(chapters.as_deref()) {
        files.extend(output_files(parent)?);
        if options.keep_editing_source || (options.keep_audio_source && parent == directory) {
            if let Some(sources) = editing_source_directory(parent)? {
                files.extend(output_files(&sources)?);
            }
        }
    }
    for (_, _, tracks) in crate::source_tracks::track_directories(directory, options)? {
        files.extend(output_files(&tracks)?);
    }
    Ok(files)
}

fn output_size(directory: &Path, options: &DownloadOptions) -> Result<u64, String> {
    finished_output_files(directory, options)?
        .iter()
        .try_fold(0u64, |total, file| {
            file.metadata()
                .map(|metadata| total.saturating_add(metadata.len()))
                .map_err(|error| format!("无法核对成品大小。{error}"))
        })
}

#[test]
fn finished_size_includes_chapters_and_audio_but_excludes_internal_receipts() {
    let directory = tempfile::tempdir().unwrap();
    let chapters = directory.path().join("章节");
    fs::create_dir(&chapters).unwrap();
    fs::write(directory.path().join("media.mp4"), [0; 17]).unwrap();
    fs::write(directory.path().join("media-音轨001.wav"), [0; 19]).unwrap();
    fs::write(directory.path().join(crate::pack_audio::JOURNAL), [0; 23]).unwrap();
    fs::write(chapters.join("chapter.mp4"), [0; 29]).unwrap();
    let sources = directory
        .path()
        .join(crate::output_inventory::EDITING_SOURCES);
    fs::create_dir(&sources).unwrap();
    fs::write(sources.join("media.mkv"), [0; 31]).unwrap();
    let chapter_sources = chapters.join(crate::output_inventory::EDITING_SOURCES);
    fs::create_dir(&chapter_sources).unwrap();
    fs::write(chapter_sources.join("chapter.mkv"), [0; 37]).unwrap();
    let mut options = DownloadOptions::default();
    assert_eq!(output_size(directory.path(), &options).unwrap(), 36);
    options.advanced.split_chapters = true;
    assert_eq!(output_size(directory.path(), &options).unwrap(), 65);
    options.keep_editing_source = true;
    assert_eq!(output_size(directory.path(), &options).unwrap(), 133);
    options.advanced.split_chapters = false;
    assert_eq!(output_size(directory.path(), &options).unwrap(), 67);
    let source_tracks = directory.path().join("原始轨道/audio");
    fs::create_dir_all(&source_tracks).unwrap();
    fs::write(source_tracks.join("media.fa1.m4a"), [0; 41]).unwrap();
    options.keep_source_tracks = true;
    assert_eq!(output_size(directory.path(), &options).unwrap(), 108);
    let audio = DownloadOptions {
        mode: Mode::Audio,
        keep_audio_source: true,
        ..Default::default()
    };
    assert_eq!(output_size(directory.path(), &audio).unwrap(), 67);
}

fn export_text_subtitles(directory: &Path) -> Result<(), String> {
    let tags =
        regex::Regex::new(r"</?(?:i|b|u|s|font)(?:\s[^>]*)?>").expect("subtitle style regex");
    for file in output_files(directory)?.into_iter().filter(|path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("srt"))
    }) {
        let subtitle =
            fs::read_to_string(&file).map_err(|error| format!("无法读取字幕文本。{error}"))?;
        let mut text = String::new();
        let mut in_cue = false;
        for line in subtitle.lines().map(str::trim) {
            if line.is_empty() {
                in_cue = false;
            } else if line.contains("-->") {
                in_cue = true;
            } else if in_cue {
                text.push_str(&tags.replace_all(line, ""));
                text.push('\n');
            }
        }
        if !text.trim().is_empty() {
            fs::write(file.with_extension("txt"), text)
                .map_err(|error| format!("无法写入纯文本字幕。{error}"))?;
            fs::remove_file(file).map_err(|error| format!("无法清理临时字幕。{error}"))?;
        }
    }
    Ok(())
}

pub fn select_output(task: &Task, directory: &Path) -> Result<PathBuf, String> {
    select_output_for_files(
        task,
        directory,
        &task.media_files,
        &task.subtitle_files,
        &task.audio_files,
    )
}

fn select_output_for_files(
    task: &Task,
    directory: &Path,
    media_files: &[String],
    subtitle_files: &[String],
    audio_files: &[String],
) -> Result<PathBuf, String> {
    let files = output_files(directory)?;
    let options = &task.options;
    if options.mode == Mode::Chat {
        let mut logs = files
            .into_iter()
            .filter(|file| crate::replay_chat::is_chat_file(file));
        return match (logs.next(), logs.next()) {
            (Some(path), None) => Ok(path),
            (None, _) => Err(crate::replay_chat::MISSING.into()),
            _ => Err("返回了多份聊天记录，请重新解析并选择单个回放。".into()),
        };
    }
    if options.mode == Mode::Cover {
        let mut covers = files.into_iter().filter(|file| {
            file.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    options
                        .advanced
                        .matches_thumbnail(&name.to_ascii_lowercase())
                })
        });
        return match (covers.next(), covers.next()) {
            (Some(path), None) => Ok(path),
            (Some(_), Some(_)) => Ok(directory.to_path_buf()),
            _ => Err(crate::source_cover::MISSING.into()),
        };
    }
    if options.wants_pack_audio()
        && (audio_files.is_empty()
            || audio_files.iter().any(|name| {
                !files.iter().any(|path| {
                    path.file_name().and_then(|file| file.to_str()) == Some(name.as_str())
                })
            }))
    {
        return Err("未找到完整的独立音轨成品".into());
    }
    if options.tracks_actual_media_files() {
        let matches: Vec<_> = files
            .iter()
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| media_files.iter().any(|expected| expected == name))
            })
            .collect();
        if media_files.is_empty() || matches.len() != media_files.len() {
            return Err("未找到原始媒体成品".into());
        }
        if options.mode == Mode::Pack
            || options.advanced.split_chapters
            || options.advanced.chapter_filter().is_some()
            || matches.len() > 1
        {
            return Ok(directory.to_path_buf());
        }
        return Ok(matches[0].to_path_buf());
    }
    let is_reported_subtitle = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| subtitle_files.iter().any(|expected| expected == name))
    };
    let is_chapter_sidecar = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| options.advanced.is_chapter_sidecar(name))
    };
    let find = |extensions: &[&str]| {
        files.iter().find(|file| {
            !is_reported_subtitle(file)
                && !is_chapter_sidecar(file)
                && file
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| {
                        extensions.contains(&extension.to_ascii_lowercase().as_str())
                    })
        })
    };
    let original_subtitles = options.subtitle_format == crate::subtitle_formats::ORIGINAL;
    let find_subtitle = || {
        if original_subtitles {
            files.iter().find(|path| is_reported_subtitle(path))
        } else {
            find(&[&options.subtitle_format])
        }
    };
    if options.mode == Mode::Pack {
        let has_output = (options.wants_video() && find(&[&options.container]).is_some())
            || (options.wants_subtitles() && find_subtitle().is_some())
            || (options.wants_cover() && find(&["jpg", "jpeg", "png", "webp", "avif"]).is_some())
            || (options.wants_description() && find(&["description"]).is_some())
            || files.iter().any(|file| {
                file.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| options.advanced.matches_sidecar(name))
            });
        if options.wants_video() && find(&[&options.container]).is_none() {
            return Err("未找到所选格式的视频文件".into());
        }
        return has_output
            .then(|| directory.to_path_buf())
            .ok_or("没有可保存的素材".into());
    }
    if options.mode == Mode::Subs && original_subtitles {
        let output = find_subtitle().ok_or("未找到可保存的原字幕成品")?;
        let available = files
            .iter()
            .filter(|path| is_reported_subtitle(path))
            .count();
        if available != subtitle_files.len() {
            return Err("部分原字幕成品缺失".into());
        }
        return Ok(if available > 1 {
            directory.to_path_buf()
        } else {
            output.clone()
        });
    }
    let expected = match options.mode {
        Mode::Audio => crate::model::audio_formats::Format::find(&options.audio_format)
            .and_then(|format| format.extension)
            .ok_or("无法识别音频成品格式")?,
        Mode::Subs => options.subtitle_format.as_str(),
        _ => options.container.as_str(),
    };
    let output =
        find(&[expected]).ok_or_else(|| format!("未找到 {} 成品文件", expected.to_uppercase()))?;
    let multiple_outputs = files
        .iter()
        .filter(|path| {
            !is_chapter_sidecar(path)
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(expected))
        })
        .count()
        > 1;
    if options.advanced.split_chapters
        || options.advanced.chapter_filter().is_some()
        || multiple_outputs
    {
        Ok(directory.to_path_buf())
    } else {
        Ok(output.clone())
    }
}

#[cfg(test)]
mod probe_error_tests {
    use super::*;

    #[tokio::test]
    async fn live_wait_output_arrives_before_the_next_newline() {
        use tokio::io::{duplex, AsyncWriteExt};

        let (mut engine, output) = duplex(128);
        let (send, mut receive) = mpsc::channel(8);
        let reader = tokio::spawn(read_lines(output, send, true));
        let wait = "[wait] Waiting for 25:01:05 - Press Ctrl+C to try now";
        engine.write_all(wait.as_bytes()).await.unwrap();
        engine.write_all(b"\r").await.unwrap();
        let started = tokio::time::timeout(Duration::from_secs(2), receive.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(started, wait);
        assert!(matches!(
            live_recording::check_progress(&started, 1000),
            Some(Update::LiveCheckAt(Some(91_065)))
        ));
        engine
            .write_all(b"[wait] Remaining time until next attempt: 00:00:01\r")
            .await
            .unwrap();
        engine
            .write_all(b"[wait] Wait period ended; Re-extracting data\r\n")
            .await
            .unwrap();
        engine.write_all(b"QD_MEDIA \"sample.mp4\"").await.unwrap();
        drop(engine);
        let countdown = receive.recv().await.unwrap();
        assert!(live_recording::check_progress(&countdown, 1000).is_none());
        let checking = receive.recv().await.unwrap();
        assert!(matches!(
            live_recording::check_progress(&checking, 1000),
            Some(Update::LiveCheckAt(None))
        ));
        assert_eq!(receive.recv().await.as_deref(), Some("QD_MEDIA \"sample.mp4\""));
        assert!(receive.recv().await.is_none());
        reader.await.unwrap();
        assert!(live_recording::check_progress(
            "[wait] Waiting for 00:60:00 - Press Ctrl+C to try now",
            1000,
        ).is_none());
    }

    #[test]
    #[ignore = "requires bundled yt-dlp"]
    fn native_filter_checks_latest_source_access_metadata() {
        tauri::async_runtime::block_on(async {
            use crate::selection::{Rejection, SelectionRules, ACCEPTED_PREFIX, ACCEPTED_TEMPLATE};
            let root = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let base = std::env::var("QD_TEST_BASE_URL").unwrap();
            let url = format!("{base}/fixture.mp4");
            let connection = Connection::default().prepare(None).unwrap();
            let mut rules = SelectionRules::default();
            rules.metadata.skip_restricted = true;
            for (value, restricted) in [
                (Some("private"), true),
                (Some("needs_auth"), true),
                (Some("subscriber_only"), true),
                (Some("premium_only"), true),
                (Some("unlisted"), false),
                (Some("public"), false),
                (None, false),
            ] {
                let mut document = serde_json::json!({
                    "id": "fixture", "title": "访问状态样本", "webpage_url": url,
                    "extractor": "generic", "extractor_key": "Generic",
                    "formats": [{"format_id": "main", "url": url, "ext": "mp4",
                                 "vcodec": "h264", "acodec": "aac", "height": 360}]
                });
                if let Some(value) = value {
                    document["availability"] = serde_json::json!(value);
                }
                let item = media_with_url(&document, url.clone(), None, false, None);
                assert_eq!(item.availability.is_some(), value.is_some());
                assert_eq!(rules.known_rejection(&item).is_some(), restricted);
                let (mut command, _cache) = tools.command(&connection).await.unwrap();
                command.args(rules.arguments()).args([
                    "--simulate",
                    "--no-quiet",
                    "--print",
                    ACCEPTED_TEMPLATE,
                ]);
                let _input = load_media_document(&mut command, &document, "本地测试").unwrap();
                let output = command.output().await.unwrap();
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(
                    output.status.success(),
                    "{stdout} {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    stdout.lines().any(|line| line.starts_with(ACCEPTED_PREFIX)),
                    !restricted,
                    "{stdout}"
                );
                if restricted {
                    assert_eq!(
                        stdout.lines().find_map(|line| rules.rejection(line)),
                        Some(Rejection::RestrictedSource),
                        "{stdout}"
                    );
                }
            }
        });
    }

    const YOUTUBE: &str = "https://www.youtube.com/watch?v=5eON_8rgKzk";
    const YOUTUBE_WARNING: &str =
        "WARNING: [youtube] 5eON_8rgKzk: Unable to download webpage: HTTP Error 429: Too Many Requests";
    const YOUTUBE_CHALLENGE: &str = "[youtube] 5eON_8rgKzk: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
    const BILIBILI_ERROR: &str =
        "ERROR: Blender: Unable to download JSON metadata: HTTP Error 412: Precondition Failed";
    const BILIBILI_REFUSAL: &str =
        "哔哩哔哩拒绝了这次解析请求（HTTP 412）。请稍后重试，或在网站上确认内容可访问。";

    fn parse(
        target: &str,
        kind: Probe,
        successful: bool,
        stdout: &[u8],
        stderr: &str,
    ) -> Result<Probed, String> {
        parse_probe_output(
            target,
            &kind,
            successful,
            stdout,
            stderr,
            &Connection::default().prepare(None).unwrap(),
        )
    }

    #[test]
    fn offers_network_recovery_from_a_probe_without_playable_results() {
        let target = "https://example.test/clip";
        let playlist = || Probe::Playlist("1:101".into());
        let placeholder = br#"{"title":"Metadata only","formats":[]}"#;
        for stderr in [
            "WARNING: [generic] ProxyError: HTTP Error 407: Proxy Authentication Required\nWARNING: No video formats found!",
            "WARNING: [generic] Unable to download webpage: <urlopen error Temporary failure in name resolution>",
            "WARNING: [generic] The read operation timed out",
        ] {
            let message = parse(target, playlist(), true, placeholder, stderr)
                .err()
                .expect("no playable media");
            let failure = LinkFailure::new(2, message, None);
            assert!(failure.network_settings, "{}", failure.message);
            assert!(!failure.login_settings);
        }

        let stderr = "WARNING: Proxy connection refused\nERROR: HTTP Error 403: Forbidden";
        let message = parse(target, playlist(), false, placeholder, stderr)
            .err()
            .unwrap();
        let failure = LinkFailure::new(2, message, None);
        assert!(!failure.network_settings);
        assert!(!failure.login_settings);
        let healthy = br#"{"title":"Fixture","formats":[{"format_id":"18"}]}"#;
        assert!(parse(target, playlist(), true, healthy, stderr).is_ok());

        let login = LinkFailure::new(2, "ERROR: HTTP Error 401: Unauthorized", None);
        assert!(login.login_settings);
        assert!(!login.network_settings);
        let throttled = LinkFailure::new(2, YOUTUBE_PROBE_THROTTLED, Some(42));
        assert!(throttled.login_settings);
        assert!(!throttled.network_settings);
    }

    #[test]
    fn offers_login_recovery_when_bilibili_watch_later_requires_an_account() {
        let target = "https://www.bilibili.com/watchlater/#/list";
        let stderr = "ERROR: [BilibiliWatchlater] watchlater: You need to login to access your watchlater list";
        let error = parse(target, Probe::Playlist("1:101".into()), false, b"null", stderr)
            .err()
            .expect("logged-out account list");
        let failure = LinkFailure::new(1, error, None);
        assert!(failure.login_settings);
        assert!(!failure.network_settings);
    }

    #[test]
    fn reports_creator_page_restrictions_from_actual_extractor_messages() {
        let bilibili = "https://space.bilibili.com/3985676/upload/video";
        let stderr = "ERROR: [BilibiliSpaceVideo] 3985676: Request is blocked by server (412), please wait and try later.";
        assert_eq!(
            parse(
                bilibili,
                Probe::Playlist("1:101".into()),
                false,
                b"null",
                stderr
            )
            .err(),
            Some(BILIBILI_REFUSAL.into())
        );
        let rejected = "ERROR: [BilibiliSpaceVideo] 3985676: Request is rejected by server (352)";
        let blocked = "ERROR: [BilibiliSpaceVideo] 3985676: Request is blocked by server (401), please wait and try later.";
        for (stderr, code) in [(rejected, 352), (blocked, 401)] {
            assert_eq!(
                parse(
                    bilibili,
                    Probe::Playlist("1:101".into()),
                    false,
                    b"null",
                    stderr
                )
                .err(),
                Some(format!(
                    "哔哩哔哩拒绝了这次投稿列表请求（站点代码 {code}）。"
                ))
            );
            assert_eq!(
                probe_site_hint("https://example.test/3985676/video", stderr, None),
                None
            );
            assert_eq!(probe_http_status(stderr), None);
        }

        let douyin = "https://www.douyin.com/user/MS4wLjABAAA_";
        let error = format!("ERROR: Unsupported URL: {douyin}");
        assert_eq!(
            parse(
                douyin,
                Probe::Playlist("1:101".into()),
                false,
                b"null",
                &error
            )
            .err(),
            Some("yt-dlp 暂不支持读取抖音博主主页的作品列表。".into())
        );
        assert!(!is_douyin_creator(
            &web_url(&format!("{douyin}?modal_id=123")).unwrap()
        ));
    }

    #[test]
    fn preserves_youtube_throttle_before_challenge_or_empty_formats() {
        let stderr = format!(
            "{YOUTUBE_WARNING}\nWARNING: HTTP Error 403: Forbidden\nERROR: {YOUTUBE_CHALLENGE}"
        );
        assert_eq!(
            parse(YOUTUBE, Probe::Media(None), false, b"null", &stderr).err(),
            Some(YOUTUBE_PROBE_THROTTLED.into())
        );
        let stderr = format!(
            "{YOUTUBE_WARNING}\nWARNING: {YOUTUBE_CHALLENGE}\nWARNING: No video formats found!"
        );
        let placeholder =
            br#"{"title":"Big Buck Bunny","formats":[],"subtitles":{},"thumbnails":[{}]}"#;
        let list_probe = || Probe::Playlist("1:101".into());
        assert_eq!(
            parse(YOUTUBE, list_probe(), true, placeholder, &stderr).err(),
            Some(YOUTUBE_PROBE_THROTTLED.into())
        );
        let storyboard_only = br#"{
            "webpage_url":"https://www.youtube.com/watch?v=5eON_8rgKzk",
            "ext":"mhtml","url":"https://i.ytimg.com/sb/example.jpg",
            "formats":[{"format_id":"sb0","ext":"mhtml","vcodec":"none","acodec":"none"}]
        }"#;
        assert_eq!(
            parse(YOUTUBE, list_probe(), true, storyboard_only, &stderr).err(),
            Some(YOUTUBE_PROBE_THROTTLED.into())
        );
        let document = serde_json::from_slice(storyboard_only).unwrap();
        assert!(media_from_json(&document, Some(YOUTUBE), None)
            .unwrap()
            .formats
            .is_empty());
        let healthy = br#"{"title":"Big Buck Bunny","formats":[{"format_id":"18"}]}"#;
        let healthy = parse(YOUTUBE, list_probe(), true, healthy, &stderr).unwrap();
        assert!(healthy.warning.is_none());
        assert!(healthy.rate_limited);
        let challenge_only = format!("ERROR: {YOUTUBE_CHALLENGE}");
        let hint = parse(YOUTUBE, Probe::Media(None), false, b"null", &challenge_only)
            .err()
            .unwrap();
        assert!(hint.contains("浏览器完成安全验证"));
        assert!(!hint.contains("cookies"));
    }

    #[test]
    fn keeps_the_share_times_extracted_by_yt_dlp_and_ignores_bad_intervals() {
        let mut document = serde_json::json!({
            "webpage_url": YOUTUBE,
            "start_time": 2,
            "end_time": 5.1,
        });
        let input = "https://youtu.be/5eON_8rgKzk?t=2&end=5.1";
        let item = media_from_json(&document, Some(input), None).unwrap();
        assert_eq!(item.url, YOUTUBE);
        assert_eq!(
            item.link_times,
            vec![clips::LinkTime {
                start: 2.0,
                end: Some(5.1)
            }]
        );

        document["end_time"] = serde_json::json!(1);
        assert!(media_from_json(&document, Some(input), None)
            .unwrap()
            .link_times
            .is_empty());
        document["end_time"] = Value::Null;
        assert_eq!(
            media_from_json(&document, Some(input), None)
                .unwrap()
                .link_times[0]
                .end,
            None
        );
        assert!(media_from_json(&document, None, None)
            .unwrap()
            .link_times
            .is_empty());
    }

    #[test]
    fn distinguishes_bilibili_refusal_from_partial_or_healthy_results() {
        let target = "bilisearch3:Blender";
        let list_probe = || Probe::Playlist("1:101".into());
        let placeholder = br#"{"_type":"playlist","requested_entries":[1],"entries":[null]}"#;
        assert_eq!(
            parse(target, list_probe(), false, placeholder, BILIBILI_ERROR).err(),
            Some(BILIBILI_REFUSAL.into())
        );
        let partial = br#"{"_type":"playlist","entries":[{"url":"https://www.bilibili.com/video/BV1bK411W797"},null]}"#;
        assert_eq!(
            parse(target, list_probe(), false, partial, BILIBILI_ERROR)
                .unwrap()
                .warning
                .as_deref(),
            Some(BILIBILI_REFUSAL)
        );
        assert!(parse(target, list_probe(), true, partial, BILIBILI_ERROR)
            .unwrap()
            .warning
            .is_none());
        assert!(parse(target, list_probe(), true, br#"{"entries":[]}"#, "")
            .unwrap()
            .warning
            .is_none());
    }

    #[test]
    fn recognizes_the_douyin_curated_video_and_reports_cookie_requirements() {
        let curated = "https://www.douyin.com/jingxuan?modal_id=7687104957715156287";
        let video = "https://www.douyin.com/video/7687104957715156287";
        assert_eq!(web_url(curated).unwrap().as_str(), video);
        for unchanged in [
            "https://www.douyin.com/jingxuan",
            "https://www.douyin.com/jingxuan?modal_id=invalid",
            "https://www.douyin.com/jingxuan?modal_id=1&modal_id=2",
            "https://www.douyin.com.sharing.example/jingxuan?modal_id=7687104957715156287",
        ] {
            assert_eq!(web_url(unchanged).unwrap().as_str(), unchanged);
        }
        let stderr = "WARNING: [Douyin] 7687104957715156287: Failed to download web detail JSON: HTTP Error 403: Forbidden\nERROR: [Douyin] 7687104957715156287: Fresh cookies (not necessarily logged in) are needed";
        let hint = parse(video, Probe::Media(None), false, b"null", stderr)
            .err()
            .unwrap();
        assert!(hint.contains("抖音需要当前浏览器的 Cookies"));
        assert!(hint.contains("网络与登录"));
        assert_eq!(
            parse(
                "https://example.com/clip",
                Probe::Media(None),
                false,
                b"null",
                YOUTUBE_WARNING
            )
            .err()
            .as_deref(),
            Some("网站限制请求频率（HTTP 429）。请稍后重试。")
        );
    }

    #[test]
    fn malformed_netrc_is_reported_without_echoing_its_contents() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("accounts.txt");
        fs::write(&path, b"machine vimeo login abc fixture-secret").unwrap();
        let target = "https://vimeo.com/fixture";
        let connection = Connection {
            site_logins: BTreeMap::from([(
                "vimeo.com".into(),
                crate::connection::SiteLogin::Netrc {
                    path: path.to_string_lossy().into_owned(),
                },
            )]),
            ..Default::default()
        };
        let prepared = connection.prepare(Some("vimeo.com")).unwrap();
        let messages = "WARNING: [vimeo] Failed to parse .netrc: bad follower token 'fixture-secret'\nERROR: [vimeo] Login required";
        let failure = parse_probe_output(
            target,
            &Probe::Media(None),
            false,
            b"null",
            messages,
            &prepared,
        )
        .err()
        .unwrap();
        assert!(failure.contains("无法解析账号文件"));
        assert!(!failure.contains("fixture-secret"));
        let report = crate::diagnostics::DiagnosticTrace::legacy(&failure).report();
        assert_eq!(serde_json::to_value(report).unwrap()["loginSettings"], true);
        let rate_limit = format!("{messages}\nERROR: HTTP Error 429: Too Many Requests");
        assert!(parse_probe_output(
            target,
            &Probe::Media(None),
            false,
            b"null",
            &rate_limit,
            &prepared
        )
        .err()
        .unwrap()
        .contains("HTTP 429"));
    }

    #[tokio::test]
    #[ignore = "requires the bundled yt-dlp and local media fixture"]
    async fn bundled_engine_uses_site_netrc_for_analysis_simulation_and_download() {
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let target = format!("{base}/netrc/fixture");
        let site = site_limits::site_for_url(&target).unwrap();
        let resources = std::env::var("QD_TEST_RESOURCES").unwrap();
        let root = tempfile::tempdir().unwrap();
        let account_file = root.path().join("local accounts.txt");
        fs::write(
            &account_file,
            b"machine qd-test login fixture-user password dummy-secret\n",
        )
        .unwrap();
        let connection = Connection {
            site_logins: BTreeMap::from([(
                site.clone(),
                crate::connection::SiteLogin::Netrc {
                    path: account_file.to_string_lossy().into_owned(),
                },
            )]),
            ..Default::default()
        };
        let plugins = root.path().join("plugins");
        let extractors = plugins.join("fixture/yt_dlp_plugins/extractor");
        fs::create_dir_all(&extractors).unwrap();
        fs::write(
            extractors.join("auth_fixture.py"),
            r#"
from yt_dlp.extractor.common import InfoExtractor
from yt_dlp.utils import ExtractorError

class QuickDownloadNetrcTestIE(InfoExtractor):
    _VALID_URL = r'http://127\.0\.0\.1:\d+/netrc/(?P<id>fixture)$'
    _NETRC_MACHINE = 'qd-test'
    _logged_in = False

    def _perform_login(self, username, password):
        self._logged_in = (username, password) == ('fixture-user', 'dummy-secret')

    def _real_extract(self, url):
        if not self._logged_in:
            raise ExtractorError('Login required', expected=True)
        return {
            'id': self._match_id(url),
            'title': 'Local authenticated media',
            'formats': [{'url': url.split('/netrc/', 1)[0] + '/fixture.mp4',
                         'format_id': 'local-mp4', 'ext': 'mp4'}],
        }
"#,
        )
        .unwrap();
        let tools = Tools::discover(Path::new(&resources), root.path().join("cache"));
        let task_output = root.path().join("download.mp4");
        let download_options = crate::connection::DownloadTransfer::default();
        for stage in ["analysis", "simulation", "download"] {
            let connection = if stage == "analysis" {
                connection.prepare(Some(&site))
            } else {
                connection.prepare_for_download(&download_options, Some(&site))
            }
            .unwrap();
            let (mut command, _cache) = tools.command(&connection).await.unwrap();
            command.arg("--plugin-dirs").arg(&plugins);
            command.args(["--use-extractors", "QuickDownloadNetrcTest"]);
            match stage {
                "analysis" => {
                    command.args(["--dump-single-json", "--skip-download"]);
                }
                "simulation" => {
                    command.args(["--simulate", "--print", "%(format_id)s"]);
                }
                _ => {
                    command.arg("-o").arg(&task_output);
                }
            }
            let result = command.args(["--", &target]).output().await.unwrap();
            assert!(
                result.status.success(),
                "{stage}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(!stdout.contains("dummy-secret"));
            if stage == "analysis" {
                let document: Value = serde_json::from_slice(&result.stdout).unwrap();
                assert_eq!(document["title"], "Local authenticated media");
            } else if stage == "simulation" {
                assert_eq!(stdout.trim(), "local-mp4");
                assert!(!task_output.exists());
            }
        }
        let mp4 = fs::read(task_output).unwrap();
        assert!(mp4.len() > 20_000);
        assert_eq!(&mp4[4..8], b"ftyp");
    }

    #[cfg(unix)]
    #[test]
    fn curated_video_can_be_retried_with_explicit_browser_settings() {
        use crate::connection::{CookieBrowser, SiteLogin};
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let resources = scratch.path().join("resources");
        fs::create_dir_all(resources.join("tools")).unwrap();
        let executable = resources.join("tools/yt-dlp");
        fs::write(
            &executable,
            r#"#!/bin/sh
login=false
for argument do
  case "$argument" in
    --cookies-from-browser) next_login=true ;;
    firefox|chrome) if "${next_login:-false}"; then login="$argument"; fi ;;
  esac
done
case "$argument" in
  ytsearch1:Sample)
    test "$login" = chrome || exit 2
    printf '%s\n' '{"entries":[{"id":"5eON_8rgKzk","title":"Sample","url":"https://www.youtube.com/watch?v=5eON_8rgKzk"}]}'
    exit 0
    ;;
  https://www.douyin.com/video/7687104957715156287) ;;
  *) exit 2 ;;
esac
if test "$login" = firefox; then
  printf '%s\n' '{"id":"7687104957715156287","title":"Sample","extractor_key":"Douyin","formats":[{"format_id":"hd","ext":"mp4","height":720,"vcodec":"avc1","acodec":"aac"}]}'
else
  printf '%s\n' 'ERROR: [Douyin] 7687104957715156287: Fresh cookies (not necessarily logged in) are needed' >&2
  exit 1
fi
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(&resources, scratch.path().join("cache"));
        let curated = "https://www.douyin.com/jingxuan?modal_id=7687104957715156287";
        tauri::async_runtime::block_on(async {
            let first = tools
                .analyze_links(vec![curated.into()], None, &Connection::default(), None)
                .await
                .unwrap();
            assert!(first.result.items.is_empty());
            assert!(first.failures[0].login_settings);
            let resolved = "https://www.douyin.com/video/7687104957715156287";
            assert_eq!(first.failures[0].resolved_url.as_deref(), Some(resolved));

            let connection = Connection {
                site_logins: [
                    (
                        "douyin.com".into(),
                        SiteLogin::Browser {
                            browser: CookieBrowser::Firefox,
                            profile: None,
                        },
                    ),
                    (
                        "youtube.com".into(),
                        SiteLogin::Browser {
                            browser: CookieBrowser::Chrome,
                            profile: None,
                        },
                    ),
                ]
                .into(),
                ..Default::default()
            };
            let retried = tools
                .analyze_links(vec![curated.into()], Some(vec![1]), &connection, None)
                .await
                .unwrap();
            assert!(retried.failures.is_empty());
            assert_eq!(retried.result.items[0].url, resolved);
            assert_eq!(
                retried.result.items[0].formats[0].audio_codec.as_deref(),
                Some("aac")
            );
            let search = tools
                .search("youtube", "Sample", 1, &connection, None)
                .await
                .unwrap();
            assert_eq!(search.items[0].url, YOUTUBE);
        });
    }

    #[cfg(unix)]
    #[test]
    fn retries_and_pages_the_original_bilibili_favorite_folder_after_login() {
        use crate::connection::{CookieBrowser, SiteLogin};
        use std::os::unix::fs::PermissionsExt;

        let scratch = tempfile::tempdir().unwrap();
        let resources = scratch.path().join("resources");
        fs::create_dir_all(resources.join("tools")).unwrap();
        let executable = resources.join("tools/yt-dlp");
        fs::write(
            &executable,
            r#"#!/bin/sh
for argument do
  case "$argument" in
    firefox:Archive) signed_in=yes ;;
    101:102) next_page=yes ;;
  esac
done
test "$argument" = 'https://space.bilibili.com/1234/favlist?fid=5678&ftype=create' || exit 2
if test "$signed_in" != yes; then
  printf '%s\n' 'ERROR: [BilibiliFavoritesList] 5678: This is a private favorites list. You need to log in as its owner' >&2
  exit 1
fi
if test "$next_page" = yes; then
  printf '%s\n' '{"_type":"playlist","title":"收藏夹","extractor_key":"BilibiliFavoritesList","playlist_count":101,"entries":[{"title":"最后一项","playlist_index":101,"url":"https://www.bilibili.com/video/BVfixture101"}]}'
else
  printf '%s\n' '{"_type":"playlist","title":"收藏夹","extractor_key":"BilibiliFavoritesList","playlist_count":101,"entries":[{"title":"第一项","playlist_index":1,"url":"https://www.bilibili.com/video/BVfixture001"}]}'
fi
"#,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(&resources, scratch.path().join("cache"));
        let original = "https://space.bilibili.com/1234/favlist?ftype=create&fid=5678";
        let normalized = "https://space.bilibili.com/1234/favlist?fid=5678&ftype=create";
        tauri::async_runtime::block_on(async {
            let first = tools
                .analyze_links(
                    vec![
                        "https://space.bilibili.com/1234/favlist".into(),
                        original.into(),
                    ],
                    None,
                    &Connection::default(),
                    None,
                )
                .await
                .unwrap();
            assert!(first.result.items.is_empty());
            assert!(first.failures[0].message.contains("打开一个具体的收藏夹"));
            assert!(first.failures[1].login_settings);
            assert_eq!(first.failures[1].resolved_url.as_deref(), Some(normalized));

            let connection = Connection {
                site_logins: [(
                    "bilibili.com".into(),
                    SiteLogin::Browser {
                        browser: CookieBrowser::Firefox,
                        profile: Some("Archive".into()),
                    },
                )]
                .into(),
                ..Default::default()
            };
            let retried = tools
                .analyze_links(vec![original.into()], Some(vec![2]), &connection, None)
                .await
                .unwrap();
            assert!(retried.failures.is_empty());
            assert_eq!(retried.item_positions, vec![2]);
            assert_eq!(retried.playlists[0].source_url, normalized);
            assert_eq!(retried.playlists[0].next_start, Some(101));
            let page = tools
                .analyze_playlist_page(normalized, PlaylistRange::new(101, 101).unwrap(), &connection)
                .await
                .unwrap();
            assert_eq!(page.result.items[0].source_index, Some(101));
            assert_eq!(page.playlist.next_start, None);
        });
    }

    #[test]
    fn localizes_vimeo_logged_in_and_redacts_urls_from_generic_errors() {
        let vimeo = "https://vimeo.com/76979871";
        let stderr = "ERROR: [vimeo] 76979871: The web client only works when logged-in. Use --cookies to provide account credentials.";
        assert_eq!(
            parse(vimeo, Probe::Media(None), false, b"null", stderr).err(),
            Some("网站要求登录。请在网站确认内容可访问，再检查「设置 → 网络与登录」。".into())
        );
        let stderr = "ERROR: Unable to retrieve https://user:password@example.com/media?token=secret#logged-in through socks5h://proxy:credential@localhost:1080";
        let redacted = parse(vimeo, Probe::Media(None), false, b"null", stderr)
            .err()
            .unwrap();
        assert_eq!(redacted, "Unable to retrieve [链接] through [链接]");
    }
}

#[cfg(test)]
mod playlist_json_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bilibili_creator_playlist_keeps_post_urls_titles_and_page_positions() {
        let home = "https://space.bilibili.com/3985676";
        let uploads = format!("{home}/upload/video?order=pubdate");
        let document = json!({
            "_type": "playlist",
            "id": "3985676",
            "title": "3985676",
            "playlist_count": 145,
            "requested_entries": [101, 102, 103],
            "entries": [
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV1bK411W797"},
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV13x41117TL", "title": "已有标题"},
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV1GJ411x7h7"}
            ]
        });
        for input in [home, &uploads] {
            let page = playlist_from_json(
                &document,
                input,
                PlaylistRange::new(101, 102).unwrap(),
                false,
            )
            .unwrap();
            assert_eq!(page.playlist.title, "B 站 UP 主 3985676 · 投稿视频");
            assert_eq!(page.playlist.source_url, input);
            assert_eq!(page.playlist.next_start, Some(103));
            let items = &page.result.items;
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].title, "B 站视频 · BV1bK411W797");
            assert_eq!(items[0].source_index, Some(101));
            assert_eq!(items[0].playlist_index, None);
            assert_eq!(items[1].title, "已有标题");
        }
        assert_eq!(
            bilibili_creator_id(&web_url(&format!("{home}/favlist?fid=1")).unwrap()),
            None
        );
    }

    #[test]
    fn bilibili_parts_use_parent_title_and_source_part_number() {
        let input = "https://www.bilibili.com/video/av498159642/";
        let document = json!({
            "_type": "playlist",
            "extractor_key": "BiliBili",
            "id": "BV1bK411W797",
            "title": "物语合集",
            "requested_entries": [1, 2, 3],
            "entries": [
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV1bK411W797?p=2"},
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV1bK411W797?p=8", "title": "站点标题"},
                {"_type": "url", "ie_key": "BiliBili", "url": "https://www.bilibili.com/video/BV13x41117TL?p=1"}
            ]
        });
        let range = PlaylistRange::new(1, 3).unwrap();
        let page = playlist_from_json(&document, input, range, false).unwrap();
        let items = &page.result.items;
        assert_eq!(items[0].title, "物语合集 · P2");
        assert_eq!(items[0].source_index, Some(1));
        assert_eq!(items[0].playlist_index, None);
        assert_eq!(items[1].title, "站点标题");
        assert_eq!(items[2].title, UNTITLED_MEDIA);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bilibili_search_names_results_with_limited_detail_requests() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("yt-dlp");
        let search = json!({
            "entries": [
                {"url": "http://www.bilibili.com/video/av11"},
                {"url": "https://www.bilibili.com/video/av22", "title": "已有标题"},
                {"url": "https://www.bilibili.com/video/av33"},
                {"url": "https://www.bilibili.com/video/av44"},
                {"url": "https://example.test/video/av99"},
                {"url": "https://www.bilibili.com/cheese/play/ss55"},
                {"url": "https://www.bilibili.com/video/av66"}
            ]
        });
        let script = format!(
            r#"#!/bin/sh
for target do :; done
case "$target" in
    bilisearch7:Blender) printf '%s\n' '{search}' ;;
    https://www.bilibili.com/video/av11) printf '%s\n' '{{"title":"搜索标题一"}}' ;;
    https://www.bilibili.com/video/av33) exit 1 ;;
    https://www.bilibili.com/video/av44) printf '%s\n' '{{"title":"搜索标题四"}}' ;;
    https://www.bilibili.com/cheese/play/ss55) printf '%s\n' '{{"title":"课程标题"}}' ;;
    *) printf '%s\n' '{{"title":"不应解析"}}' ;;
esac
"#
        );
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools {
            resource_dir: directory.path().to_owned(),
            yt_dlp: Some(executable),
            ffmpeg: None,
            ffprobe: None,
            deno: None,
            aria2c: None,
            bundled_aria2c: None,
            bundled_caption_font: None,
            cache: directory.path().join("cache"),
            cache_access: Arc::default(),
            video_passwords: Arc::new(crate::video_password::Passwords::new(directory.path())),
            douyin: douyin::GuestPlayback::default(),
        };
        let result = tools
            .search("bilibili", "Blender", 7, &Connection::default(), None)
            .await
            .unwrap();
        let titles: Vec<_> = result
            .items
            .iter()
            .map(|item| item.title.as_str())
            .collect();
        assert_eq!(
            titles,
            [
                "搜索标题一",
                "已有标题",
                "哔哩哔哩 · av33",
                "搜索标题四",
                "哔哩哔哩 · 搜索结果 5",
                "课程标题",
                "哔哩哔哩 · av66"
            ]
        );
        assert_eq!(result.items[0].url, "http://www.bilibili.com/video/av11");
        assert!(result.items.iter().all(|item| item.is_flat));
    }

    #[test]
    fn source_resolution_uses_all_formats_and_preserves_uncertain_dimensions() {
        let mut formats = vec![json!({"format_id":"wide","width":2560,"height":1440})];
        formats.extend((0..140).map(|index| {
            json!({"format_id":index.to_string(),"width":1080,"height":1920,"vcodec":"avc1"})
        }));
        formats.extend([
            json!({"format_id":"audio","vcodec":"none"}),
            json!({"format_id":"storyboard","width":7680,"height":4320,"ext":"mhtml"}),
        ]);
        let mut document = json!({"formats":formats});
        let read_item = |document: &Value| {
            media_with_url(
                document,
                "https://example.test/video".into(),
                None,
                true,
                None,
            )
        };
        let item = read_item(&document);
        assert!(!item.formats.iter().any(|format| format.id == "wide"));
        let mut serialized = serde_json::to_value(item).unwrap();
        assert_eq!(
            serialized["sourceResolution"],
            json!({"dimensions":[2560,1440],"shortEdgeUpperBound":1440})
        );
        serialized
            .as_object_mut()
            .unwrap()
            .remove("sourceResolution");
        let legacy: MediaItem = serde_json::from_value(serialized).unwrap();
        assert!(legacy.source_resolution.is_none());

        let formats = document["formats"].as_array_mut().unwrap();
        formats.push(json!({"format_id":"partial","height":1920}));
        assert_eq!(
            source_resolution(&document).unwrap().short_edge_upper_bound,
            Some(1920)
        );
        document["formats"]
            .as_array_mut()
            .unwrap()
            .push(json!({"format_id":"unknown"}));
        assert_eq!(
            source_resolution(&document).unwrap().short_edge_upper_bound,
            None
        );
        let flat = read_item(&json!({"width":1080,"height":1920}));
        assert!(flat.is_flat);
        assert_eq!(
            flat.source_resolution.unwrap().dimensions,
            Some([1080, 1920])
        );
        assert_eq!(flat.source_resolution.unwrap().short_edge_upper_bound, None);
        assert_eq!(
            source_resolution(&json!({"formats":[{"format_id":"audio","vcodec":"none"}]}))
                .unwrap()
                .short_edge_upper_bound,
            Some(0)
        );
    }

    #[test]
    fn scheduled_live_times_use_release_metadata_for_upcoming_broadcasts_only() {
        let read = |document: Value| {
            media_with_url(
                &document,
                "https://example.test/broadcast".into(),
                None,
                false,
                None,
            )
        };
        let upcoming = read(json!({
            "live_status": "is_upcoming", "release_timestamp": 1800000000.25, "timestamp": 1799999000,
        }));
        assert_eq!(upcoming.scheduled_live_at, Some(1800000001));
        let mut serialized = serde_json::to_value(upcoming).unwrap();
        assert_eq!(serialized["scheduledLiveAt"], 1800000001);
        serialized.as_object_mut().unwrap().remove("scheduledLiveAt");
        let restored: MediaItem = serde_json::from_value(serialized).unwrap();
        assert_eq!(restored.live_status.as_deref(), Some("is_upcoming"));
        assert_eq!(restored.scheduled_live_at, None);

        for state in ["is_live", "was_live", "post_live", "not_live"] {
            assert_eq!(
                read(json!({ "live_status": state, "release_timestamp": 1800000000 }))
                    .scheduled_live_at,
                None,
            );
        }
        for invalid in [
            json!(null),
            json!(0),
            json!(-1),
            json!("1800000000"),
            json!(253402300800_u64),
        ] {
            assert_eq!(
                read(json!({
                    "live_status": "is_upcoming",
                    "release_timestamp": invalid,
                    "timestamp": 1800000000,
                })).scheduled_live_at,
                None,
            );
        }
    }

    #[test]
    fn media_dates_are_valid_utc_calendar_dates_and_optional_in_old_records() {
        let cases = [
            (
                json!({"upload_date": "20240229", "release_date": "20240301"}),
                Some("2024-02-29"),
            ),
            (
                json!({"upload_date": "19000229", "release_date": "2000-02-29"}),
                Some("2000-02-29"),
            ),
            (json!({"timestamp": 1709164800}), Some("2024-02-29")),
            (json!({"release_timestamp": -0.5}), Some("1969-12-31")),
            (json!({"timestamp": -62135596800.0}), Some("0001-01-01")),
            (json!({"timestamp": 253402214400.0}), Some("9999-12-31")),
            (json!({"timestamp": 253402300800.0}), None),
            (
                json!({"upload_date": "2024-02-30", "release_date": "2024-13-01"}),
                None,
            ),
        ];
        for (document, expected) in cases {
            let item = media_with_url(
                &document,
                "https://example.test/video".into(),
                None,
                true,
                None,
            );
            assert_eq!(item.published_on.as_deref(), expected, "{document}");
            let mut serialized = serde_json::to_value(item).unwrap();
            assert_eq!(
                serialized.get("publishedOn").and_then(Value::as_str),
                expected
            );
            serialized.as_object_mut().unwrap().remove("publishedOn");
            let legacy: MediaItem = serde_json::from_value(serialized).unwrap();
            assert!(legacy.published_on.is_none());
        }
    }

    #[test]
    fn retains_canonical_urls_and_reports_missing_positions() {
        let input = "https://example.com/playlist";
        let canonical = "https://example.com/video/101";
        let document = json!({
            "_type": "playlist",
            "webpage_url": input,
            "requested_entries": [101, 102, 103, 104],
            "entries": [
                {"playlist_index": 101, "webpage_url": canonical, "view_count": 0, "url": "https://cdn.example.com/stream"},
                null,
                {"playlist_index": 104, "_type": "url", "url": "https://example.com/video/104"}
            ]
        });
        let page = playlist_from_json(
            &document,
            input,
            PlaylistRange::new(101, 103).unwrap(),
            false,
        )
        .unwrap();
        assert_eq!(page.result.items.len(), 1);
        assert_eq!(page.result.items[0].url, canonical);
        assert_eq!(page.result.items[0].playlist_index, None);
        assert!(page.result.items[0].is_flat);
        assert_eq!(page.result.items[0].view_count, Some(0));
        assert_eq!(page.playlist.next_start, Some(104));
        assert_eq!(page.result.warnings, ["本段有 2 项暂时无法解析"]);
    }

    #[test]
    fn interrupted_page_resumes_after_observed_positions_even_if_total_is_known() {
        let input = "https://www.youtube.com/playlist?list=PLExample";
        let range = PlaylistRange::new(101, 200).unwrap();
        let document = json!({
            "_type": "playlist",
            "playlist_count": 450,
            "requested_entries": [101, 102, 103],
            "entries": [
                {"_type": "url", "url": "https://www.youtube.com/watch?v=5eON_8rgKzk"},
                null,
                {"_type": "url", "url": "https://www.youtube.com/watch?v=KYJHF-8T7xw"}
            ]
        });
        let page = playlist_from_json(&document, input, range, true).unwrap();
        assert!(page.interrupted);
        assert_eq!(page.playlist.end, 103);
        assert_eq!(page.playlist.total, Some(450));
        assert_eq!(page.playlist.next_start, Some(104));
        assert_eq!(page.result.items.len(), 2);
        assert_eq!(page.result.items[1].source_index, Some(103));
        assert_eq!(page.result.warnings, ["本段有 1 项暂时无法解析"]);
    }

    #[test]
    fn engagement_counts_are_optional_nonnegative_safe_integers() {
        for (count, expected) in [
            (json!(0), Some(0)),
            (json!(1200), Some(1200)),
            (json!(MAX_SAFE_JSON_INTEGER), Some(MAX_SAFE_JSON_INTEGER)),
            (json!(MAX_SAFE_JSON_INTEGER + 1), None),
            (json!(-1), None),
            (json!(1.25), None),
            (json!("1200"), None),
            (Value::Null, None),
        ] {
            let item = media_from_json(
                &json!({"url": "https://example.test/media", "view_count": count, "like_count": count,
                    "comment_count": count, "license": " CC BY 4.0 "}),
                None,
                None,
            )
            .unwrap();
            assert_eq!(item.view_count, expected);
            assert_eq!((item.like_count, item.comment_count), (expected, expected));
            assert_eq!(item.license.as_deref(), Some("CC BY 4.0"));
            let mut stored = serde_json::to_value(item).unwrap();
            assert_eq!(stored.get("viewCount").and_then(Value::as_u64), expected);
            stored.as_object_mut().unwrap().remove("viewCount");
            assert!(serde_json::from_value::<MediaItem>(stored)
                .unwrap()
                .view_count
                .is_none());
        }
    }

    #[test]
    fn sparse_playlist_rows_keep_request_order_and_refuse_shifted_indices() {
        let input = "https://example.com/playlist";
        let canonical = "https://example.com/video/8";
        let document = json!({
            "_type": "playlist",
            "requested_entries": [8, 3, 4],
            "entries": [
                {"webpage_url": canonical},
                null,
                {"playlist_index": 4, "webpage_url": input, "formats": []}
            ]
        });
        let selection = PlaylistSelection::parse("4,8,3,2", None).unwrap();
        let output = playlist_selection_from_json(&document, input, &selection)
            .unwrap()
            .unwrap();
        let [embedded, direct] = output.result.items.as_slice() else {
            panic!("expected two identified entries")
        };
        assert_eq!(
            (
                embedded.url.as_str(),
                embedded.source_index,
                embedded.playlist_index
            ),
            (input, Some(4), Some(4))
        );
        assert_eq!(
            (
                direct.url.as_str(),
                direct.source_index,
                direct.playlist_index
            ),
            (canonical, Some(8), None)
        );
        assert_eq!(output.missing_indices, [3, 2]);

        let ambiguous = json!({
            "_type": "playlist",
            "requested_entries": [4, 8, 3, 2],
            "entries": [{"webpage_url": canonical}]
        });
        let output = playlist_selection_from_json(&ambiguous, input, &selection)
            .unwrap()
            .unwrap();
        assert!(output.result.items.is_empty());
        assert_eq!(output.missing_indices, [4, 8, 3, 2]);
    }
}

#[cfg(all(test, unix))]
mod source_search_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn searches_in_fixed_provider_order_and_retains_results_after_refusal() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("yt-dlp");
        let script = r#"#!/bin/sh
for target do :; done
case "$target" in
    ytsearch3:mixed)
        sleep 0.1
        printf '%s\n' '{"entries":[{"url":"https://example.test/shared","title":"First title"},{"url":"https://example.test/video","title":"A video"},{"url":"https://example.test/shared","title":"Repeated"}]}'
        ;;
    bilisearch3:mixed)
        printf '%s\n' '{"entries":[null]}'
        printf '%s\n' 'ERROR: mixed: Unable to download JSON metadata: HTTP Error 412: Precondition Failed' >&2
        exit 1
        ;;
    scsearch3:mixed)
        printf '%s\n' '{"entries":[{"url":"https://example.test/shared","title":"Other title"},{"url":"https://example.test/audio","title":"An audio track"}]}'
        ;;
    ytsearch3:empty|bilisearch3:empty|scsearch3:empty)
        printf '%s\n' '{"entries":[]}'
        ;;
    *) exit 2 ;;
esac
"#;
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools {
            resource_dir: directory.path().to_owned(),
            yt_dlp: Some(executable),
            ffmpeg: None,
            ffprobe: None,
            deno: None,
            aria2c: None,
            bundled_aria2c: None,
            bundled_caption_font: None,
            cache: directory.path().join("cache"),
            cache_access: Arc::default(),
            video_passwords: Arc::new(crate::video_password::Passwords::new(directory.path())),
            douyin: douyin::GuestPlayback::default(),
        };
        let connection = Connection::default();
        let result = tools
            .search("all", "mixed", 3, &connection, None)
            .await
            .unwrap();
        let titles: Vec<_> = result
            .items
            .iter()
            .map(|item| (item.source.as_str(), item.title.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                ("YouTube", "First title"),
                ("YouTube", "A video"),
                ("SoundCloud", "An audio track"),
            ]
        );
        let [youtube, bilibili, soundcloud] = result.sources.as_slice() else {
            panic!("every source should report a result");
        };
        assert_eq!((youtube.id, youtube.count), ("youtube", 2));
        assert_eq!((bilibili.id, bilibili.count), ("bilibili", 0));
        assert!(bilibili.error.as_ref().unwrap().contains("HTTP 412"));
        assert_eq!(result.warnings.len(), 1);
        assert!(result.warnings[0].starts_with(BILIBILI_SOURCE));
        assert_eq!(
            (soundcloud.id, soundcloud.count, soundcloud.duplicates),
            ("soundcloud", 1, 1)
        );

        let empty = tools
            .search("all", "empty", 3, &connection, None)
            .await
            .unwrap();
        assert!(empty.items.is_empty());
        assert_eq!(empty.sources.len(), 3);
        assert!(empty
            .sources
            .iter()
            .all(|report| report.count == 0 && report.error.is_none()));

        let single = tools
            .search("soundcloud", "mixed", 3, &connection, None)
            .await
            .unwrap();
        assert_eq!(single.items.len(), 2);
        assert!(serde_json::to_value(single)
            .unwrap()
            .get("sources")
            .is_none());
        let error = tools
            .search("all", "mixed", 31, &connection, None)
            .await
            .err();
        assert!(error.unwrap().contains("30 条"));
    }
}
