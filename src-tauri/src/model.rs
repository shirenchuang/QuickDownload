use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use url::Url;

pub(crate) mod audio_formats;
pub(crate) mod audio_preference;
pub(crate) mod source_subtitles;
pub(crate) mod subtitle_preference;
pub(crate) mod video_picture;

pub(crate) const MAX_SAFE_JSON_INTEGER: u64 = (1 << 53) - 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtitle {
    pub id: String,
    pub label: String,
    pub automatic: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SubtitleChoice {
    pub id: String,
    pub automatic: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SubtitleSelection<'a> {
    Preferred,
    Priority(&'a subtitle_preference::SubtitlePreference),
    AllManual,
    Language(&'a str),
    Tracks(BTreeSet<&'a SubtitleChoice>),
}

impl SubtitleSelection<'_> {
    pub fn for_item<'a>(&self, subtitles: &'a [Subtitle]) -> Vec<&'a Subtitle> {
        let mut available = subtitles.iter().filter(|track| track.id != "live_chat");
        match self {
            Self::Preferred => available.take(1).collect(),
            Self::Priority(preference) => preference.select(subtitles),
            Self::AllManual => available.filter(|track| !track.automatic).collect(),
            Self::Language(language) => available
                .find(|track| track.id == *language)
                .into_iter()
                .collect(),
            Self::Tracks(selected) => available
                .filter(|track| {
                    selected
                        .iter()
                        .any(|choice| choice.id == track.id && choice.automatic == track.automatic)
                })
                .collect(),
        }
    }

    pub(crate) fn unavailable_tracks(
        &self,
        available: &[Subtitle],
        selected: &[&Subtitle],
    ) -> Vec<MissingSubtitleTrack> {
        let missing = |id: &str, automatic| MissingSubtitleTrack {
            id: id.to_owned(),
            automatic,
            file_only: false,
        };
        match self {
            Self::Tracks(choices) => choices
                .iter()
                .filter(|choice| !selected.iter().any(|track| {
                    track.id == choice.id && track.automatic == choice.automatic
                }))
                .map(|choice| missing(&choice.id, Some(choice.automatic)))
                .collect(),
            Self::Language(language) if selected.is_empty() => vec![missing(language, None)],
            Self::Priority(preference) => preference.missing_languages(available, selected)
                .iter()
                .map(|language| missing(language, None))
                .collect(),
            _ => Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Format {
    pub id: String,
    pub extension: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bitrate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<u32>,
    pub size: Option<u64>,
    pub approximate: bool,
    pub protocol: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    pub end: Option<f64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaAvailability {
    Public,
    Unlisted,
    Private,
    NeedsAuth,
    SubscriberOnly,
    PremiumOnly,
}

impl MediaAvailability {
    pub(crate) fn from_source(value: &str) -> Option<Self> {
        Some(match value {
            "public" => Self::Public,
            "unlisted" => Self::Unlisted,
            "private" => Self::Private,
            "needs_auth" => Self::NeedsAuth,
            "subscriber_only" => Self::SubscriberOnly,
            "premium_only" => Self::PremiumOnly,
            _ => return None,
        })
    }

    pub(crate) fn is_restricted(self) -> bool {
        !matches!(self, Self::Public | Self::Unlisted)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Public => "公开",
            Self::Unlisted => "不公开列出",
            Self::Private => "私密",
            Self::NeedsAuth => "需要登录",
            Self::SubscriberOnly => "仅订阅者",
            Self::PremiumOnly => "需付费权限",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItem {
    pub url: String,
    pub title: String,
    pub source: String,
    pub author: Option<String>,
    // Source text is needed for subscription matching only during a scan.
    #[serde(skip)]
    pub(crate) source_description: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archive_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_index: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_title: Option<String>,
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub like_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<MediaAvailability>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_on: Option<String>,
    pub thumbnail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thumbnail_alternatives: Vec<String>,
    pub heights: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_resolution: Option<video_picture::SourceResolution>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orientation: Option<video_picture::Orientation>,
    pub subtitles: Vec<Subtitle>,
    #[serde(skip)]
    pub(crate) source_subtitle_match: Option<bool>,
    pub is_flat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_chat: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub douyin_guest_playback: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<Format>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chapters: Vec<Chapter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub link_times: Vec<crate::clips::LinkTime>,
    #[serde(default)]
    pub live_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_live_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_index: Option<u32>,
}

impl MediaItem {
    pub(crate) fn video_orientation(&self) -> Option<video_picture::Orientation> {
        self.orientation
            .or_else(|| video_picture::Orientation::from_formats(&self.formats))
    }

    pub(crate) fn is_audio_only(&self) -> bool {
        !self.formats.is_empty()
            && self
                .formats
                .iter()
                .all(|format| format.video_codec.as_deref() == Some("none"))
    }

    pub(crate) fn source_short_edge(&self) -> Option<u32> {
        self.source_resolution
            .and_then(|source| source.dimensions)
            .map(|[width, height]| width.min(height))
            .filter(|&edge| edge > 0)
            .or_else(|| {
                self.formats
                    .iter()
                    .filter(|format| {
                        format.video_codec.as_deref() != Some("none")
                            && format.extension != "mhtml"
                            && format.protocol.as_deref() != Some("mhtml")
                    })
                    .filter_map(|format| Some(format.width?.min(format.height?)))
                    .filter(|&edge| edge > 0)
                    .max()
            })
    }

    pub fn identity(&self) -> String {
        self.playlist_index.map_or_else(
            || self.url.clone(),
            |index| format!("{}\n{index}", self.url),
        )
    }
}

pub(crate) fn valid_iso_date(value: &str) -> bool {
    if value.len() != 10
        || !value.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
    {
        return false;
    }
    let year: u32 = value[..4].parse().expect("four ASCII digits");
    let month: u32 = value[5..7].parse().expect("two ASCII digits");
    let day: u32 = value[8..].parse().expect("two ASCII digits");
    year > 0 && (1..=days_in_month(year, month)).contains(&day)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    }
}

pub(crate) fn iso_date_from_timestamp(timestamp: f64) -> Option<String> {
    let days = (timestamp / 86_400.0).floor();
    // The UTC day numbers for 0001-01-01 and 9999-12-31.
    if !(-719_162.0..=2_932_896.0).contains(&days) {
        return None;
    }
    let mut days = days as i32;
    let mut year = 1970;
    let year_days = |year| 365 + i32::from(days_in_month(year, 2) == 29);
    while days < 0 {
        year -= 1;
        days += year_days(year);
    }
    while days >= year_days(year) {
        days -= year_days(year);
        year += 1;
    }
    let mut month = 1;
    while days >= days_in_month(year, month) as i32 {
        days -= days_in_month(year, month) as i32;
        month += 1;
    }
    Some(format!("{year:04}-{month:02}-{:02}", days + 1))
}

#[derive(Clone, Debug, Serialize)]
pub struct Analysis {
    pub items: Vec<MediaItem>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Video,
    Audio,
    Subs,
    Cover,
    Pack,
    Chat,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp9,
    Vp8,
}

impl VideoCodec {
    pub(crate) fn filter(self) -> String {
        let aliases = match self {
            Self::H264 => r"avc1|avc3|avc|h264|h\.264|x264",
            Self::Hevc => r"hvc1|hev1|hevc|h265|h\.265|x265|dvhe|dvh1",
            Self::Av1 => "av01|av1",
            Self::Vp9 => "vp09|vp9",
            Self::Vp8 => "vp08|vp8",
        };
        format!("[vcodec~='(?i)^(?:{aliases})(?:[._-]|$)']")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoCodecPreference {
    pub codec: VideoCodec,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

pub(crate) const VIDEO_CODEC_UNAVAILABLE: &str = "未找到符合视频编码偏好的可用格式";
pub(crate) const VIDEO_AND_AUDIO_UNAVAILABLE: &str =
    "未找到同时符合视频编码和音轨偏好的可用格式";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum QualityBasis {
    #[default]
    Height,
    ShortEdge,
}

impl QualityBasis {
    fn is_height(&self) -> bool {
        *self == Self::Height
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadOptions {
    pub mode: Mode,
    pub quality: Option<u32>,
    #[serde(default, skip_serializing_if = "QualityBasis::is_height")]
    pub quality_basis: QualityBasis,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_silent_video: bool,
    pub container: String,
    pub audio_format: String,
    pub bitrate: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_quality: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio_loudness: Option<crate::audio_loudness::Target>,
    pub subtitle_language: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_tracks: Vec<SubtitleChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle_preference: Option<subtitle_preference::SubtitlePreference>,
    pub subtitle_format: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_source_formats: Vec<String>,
    pub include_subtitles: bool,
    pub include_cover: bool,
    pub pack_video: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pack_audio: bool,
    pub pack_subtitles: bool,
    pub pack_cover: bool,
    pub pack_description: bool,
    pub start: Option<f64>,
    pub end: Option<f64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<crate::clips::ClipRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove_ranges: Vec<crate::clips::ClipRange>,
    #[serde(default)]
    pub fast_clip: bool,
    #[serde(default)]
    pub advanced: crate::advanced::AdvancedOptions,
    #[serde(default)]
    pub edit_compatible_mp4: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_editing_source: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_audio_source: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_source_tracks: bool,
    #[serde(default)]
    pub transcribe_fallback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) after_download_transcription: Option<crate::automatic_transcription::Options>,
    #[serde(default)]
    pub record_live: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_limit_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hls_sections: Vec<u32>,
    #[serde(
        default,
        skip_serializing_if = "audio_preference::AudioPreference::is_empty"
    )]
    pub audio_preference: audio_preference::AudioPreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_codec_preference: Option<VideoCodecPreference>,
    #[serde(default, skip_serializing_if = "video_picture::Preference::is_empty")]
    pub video_picture_preference: video_picture::Preference,
    #[serde(
        default,
        skip_serializing_if = "crate::connection::DownloadTransfer::is_empty"
    )]
    pub transfer: crate::connection::DownloadTransfer,
    #[serde(
        default,
        skip_serializing_if = "crate::size_limits::SizeLimits::is_empty"
    )]
    pub size_limits: crate::size_limits::SizeLimits,
    #[serde(
        default,
        skip_serializing_if = "crate::selection::SelectionRules::is_empty"
    )]
    pub selection: crate::selection::SelectionRules,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            mode: Mode::Video,
            quality: None,
            quality_basis: QualityBasis::Height,
            allow_silent_video: false,
            container: "mp4".into(),
            audio_format: "mp3".into(),
            bitrate: 192,
            audio_quality: None,
            audio_loudness: None,
            subtitle_language: None,
            subtitle_tracks: Vec::new(),
            subtitle_preference: None,
            subtitle_format: "srt".into(),
            subtitle_source_formats: Vec::new(),
            include_subtitles: false,
            include_cover: false,
            pack_video: true,
            pack_audio: false,
            pack_subtitles: true,
            pack_cover: true,
            pack_description: true,
            start: None,
            end: None,
            clips: Vec::new(),
            remove_ranges: Vec::new(),
            fast_clip: false,
            advanced: Default::default(),
            edit_compatible_mp4: false,
            keep_editing_source: false,
            keep_audio_source: false,
            keep_source_tracks: false,
            transcribe_fallback: false,
            after_download_transcription: None,
            record_live: false,
            live_limit_seconds: None,
            hls_sections: Vec::new(),
            audio_preference: Default::default(),
            video_codec_preference: None,
            video_picture_preference: Default::default(),
            transfer: Default::default(),
            size_limits: Default::default(),
            selection: Default::default(),
        }
    }
}

impl DownloadOptions {
    pub fn validate(&self) -> Result<(), String> {
        self.audio_preference.validate()?;
        self.video_picture_preference.validate()?;
        crate::subtitle_formats::normalize_source_formats(&self.subtitle_source_formats)?;
        self.advanced.validate(self.advanced_target())?;
        if self.mode == Mode::Cover && self.advanced.writes_noncover_sidecars() {
            return Err("仅下载封面时，请使用素材包保存其他附属文件。".into());
        }
        self.transfer.validate()?;
        self.size_limits.validate()?;
        self.selection.validate()?;
        if self.after_download_transcription.is_some()
            && !(self.wants_video() || self.mode == Mode::Audio)
        {
            return Err("下载后转写需要保存视频或音频。".into());
        }
        if self.edit_compatible_mp4 && !(self.wants_video() && self.container == "mp4") {
            return Err("剪辑兼容模式需要导出 MP4 视频".into());
        }
        if self.keep_editing_source
            && !(self.wants_video()
                && (self.edit_compatible_mp4
                    || self.container == "mov"
                    || (matches!(self.container.as_str(), "mp4" | "mkv" | "webm")
                        && self.supports_native_source_retention())))
        {
            return Err(
                "保留转换前视频适用于整条点播 MP4、MKV、WebM，或剪辑兼容 MP4 与 ProRes MOV。"
                    .into(),
            );
        }
        if self.keep_audio_source && !self.supports_audio_source_retention() {
            return Err(
                "保留转换前媒体适用于整条点播音频。请关闭截取、HLS 分段、录制和片段移除。".into(),
            );
        }
        if (self.edit_compatible_mp4 || self.container == "mov")
            && self
                .active_video_picture_preference()
                .is_some_and(video_picture::Preference::wants_hdr)
        {
            return Err(
                "HDR 选轨请使用普通 MP4、MKV、WebM 或随来源导出。所选剪辑模式仅处理 SDR".into(),
            );
        }
        if self.mode == Mode::Pack && self.pack_audio && !self.pack_video {
            return Err("素材包的独立音轨需要同时导出视频".into());
        }
        if !self.remove_ranges.is_empty() {
            crate::segment_removal::normalize(&self.remove_ranges)?;
            if !self.wants_video()
                || self.has_clips()
                || !self.hls_sections.is_empty()
                || self.record_live
                || self.advanced.live_from_start
                || self.advanced.wait_for_video.is_some()
                || self.advanced.chapter_filter().is_some()
            {
                return Err(
                    "移除片段需要完整点播视频。请关闭截取、章节筛选、HLS 分段和直播设置。".into(),
                );
            }
            if self
                .advanced
                .remove_chapters
                .as_deref()
                .is_some_and(|rule| !rule.trim().is_empty())
                || !self.advanced.sponsor_remove.is_empty()
            {
                return Err(
                    "请选择按时间移除，或使用高级选项中的章节与 SponsorBlock 移除。".into(),
                );
            }
            if self.wants_subtitles() && self.subtitle_format == crate::subtitle_formats::ORIGINAL {
                return Err("移除片段时请选择可重新对齐的字幕格式。".into());
            }
        }
        if self.mode == Mode::Chat && self.has_clips() {
            return Err("回放聊天沿用完整回放时间轴，不能按视频片段截取。".into());
        }
        if self.mode == Mode::Chat
            && !self.size_limits.is_empty()
            && self.size_limits.scope == crate::size_limits::SizeScope::Source
        {
            return Err("回放聊天可按最终成品合计限制大小。".into());
        }
        if self.mode == Mode::Cover
            && !self.size_limits.is_empty()
            && self.size_limits.scope == crate::size_limits::SizeScope::Source
        {
            return Err("封面可按最终成品合计限制大小。".into());
        }
        if self.record_live
            && (self.has_clips() || !(self.wants_video() || self.mode == Mode::Audio))
        {
            return Err("录制直播需要视频或音频导出，且不能设置截取片段".into());
        }
        if let Some(seconds) = self.live_limit_seconds {
            if !(1..=crate::live_recording::MAX_LIMIT_SECONDS).contains(&seconds) {
                return Err("录制时长须为 1 秒至 7 天".into());
            }
            if !(self.wants_video() || self.mode == Mode::Audio)
                || self.has_clips()
                || !self.remove_ranges.is_empty()
                || !self.hls_sections.is_empty()
                || self.advanced.chapter_filter().is_some()
            {
                return Err(
                    "限时录制需要整条直播的视频或音频。请关闭截取、移除片段、HLS 分段和章节筛选。"
                        .into(),
                );
            }
        }
        if self.has_clips()
            && (self.advanced.live_from_start || self.advanced.wait_for_video.is_some())
        {
            return Err("截取片段时无法等待或录制直播开播".into());
        }
        if !self.hls_sections.is_empty() {
            if self.hls_sections.len() > 24
                || self.hls_sections.windows(2).any(|pair| pair[0] >= pair[1])
            {
                return Err("每个任务可按清单顺序选择最多 24 个不同的 HLS 分段".into());
            }
            if !(self.wants_video() || self.mode == Mode::Audio)
                || self.has_clips()
                || self.wants_subtitles()
                || self.record_live
                || self.advanced.live_from_start
                || self.advanced.wait_for_video.is_some()
                || self.advanced.format_selector().is_some()
                || self.advanced.chapter_filter().is_some()
                || self
                    .advanced
                    .remove_chapters
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                || self.advanced.split_chapters
                || self.advanced.embed_chapters
                || !self.advanced.sponsor_mark.is_empty()
                || !self.advanced.sponsor_remove.is_empty()
            {
                return Err(
                    "HLS 分段需要视频或音频导出，并关闭源字幕、手选轨道、时间段与直播设置".into(),
                );
            }
        }
        if ![
            "mp4",
            "mkv",
            "webm",
            "mov",
            crate::original_media::VIDEO_CONTAINER,
        ]
        .contains(&self.container.as_str())
            || audio_formats::Format::find(&self.audio_format).is_none()
            || !crate::subtitle_formats::supported(&self.subtitle_format)
            || !(32..=512).contains(&self.bitrate)
            || self
                .quality
                .is_some_and(|quality| !(144..=16384).contains(&quality))
        {
            return Err("下载格式或画质设置无效".into());
        }
        if self.audio_loudness.is_some() && self.mode != Mode::Audio && !self.wants_pack_audio() {
            return Err("统一响度适用于音频下载或素材包的独立音轨。".into());
        }
        crate::audio_export::validate_format(
            &self.audio_format,
            self.bitrate,
            self.audio_quality,
            self.audio_loudness,
        )?;
        if self.subtitle_tracks.iter().any(|choice| {
            choice.id.trim().is_empty()
                || choice.id == "live_chat"
                || choice.id.chars().any(char::is_control)
        }) {
            return Err("字幕语轨无效".into());
        }
        if let Some(preference) = &self.subtitle_preference {
            preference.validate()?;
        }
        if self.mode == Mode::Pack
            && !(self.pack_video
                || self.pack_subtitles
                || self.pack_cover
                || self.pack_description
                || self.advanced.writes_standalone_sidecars())
        {
            return Err("请选择至少一种素材".into());
        }
        if !self.clips.is_empty() && (self.start.is_some() || self.end.is_some()) {
            return Err("下载选项同时包含单片段和多片段，请重新选择片段".into());
        }
        if self.has_clips() {
            let clips = self.clip_ranges();
            if clips.len() > crate::clips::MAX_RANGES {
                return Err(format!(
                    "每条媒体最多导出 {} 个片段",
                    crate::clips::MAX_RANGES
                ));
            }
            if !(self.wants_video() || self.mode == Mode::Audio)
                || clips.is_empty()
                || clips.iter().any(|clip| !clip.valid())
            {
                return Err("请填写有效的截取起止时间".into());
            }
            if self.precise_audio_clip()
                && audio_formats::Format::find(&self.audio_format)
                    .is_none_or(|format| format.extension.is_none())
            {
                return Err("精确截取音频需选择固定格式。保留源编码时可用快速截取。".into());
            }
            if self.wants_subtitles() && self.subtitle_format == crate::subtitle_formats::ORIGINAL {
                return Err("请为片段字幕选择可重新对齐时间轴的格式".into());
            }
        }
        Ok(())
    }

    pub fn has_clips(&self) -> bool {
        !self.clips.is_empty() || self.start.is_some() || self.end.is_some()
    }

    pub(crate) fn precise_audio_clip(&self) -> bool {
        self.mode == Mode::Audio && self.has_clips() && !self.fast_clip
    }

    pub(crate) fn renders_audio(&self) -> bool {
        self.mode == Mode::Audio && (self.audio_loudness.is_some() || self.precise_audio_clip())
    }

    pub(crate) fn supports_audio_source_retention(&self) -> bool {
        self.mode == Mode::Audio && self.supports_native_source_retention()
    }

    pub(crate) fn keeps_native_video_source(&self) -> bool {
        self.keep_editing_source
            && !self.edit_compatible_mp4
            && matches!(self.container.as_str(), "mp4" | "mkv" | "webm")
    }

    fn supports_native_source_retention(&self) -> bool {
        !self.has_clips()
            && self.remove_ranges.is_empty()
            && self.hls_sections.is_empty()
            && !self.record_live
            && self.live_limit_seconds.is_none()
            && !self.advanced.live_from_start
            && self.advanced.wait_for_video.is_none()
            && self.advanced.chapter_filter().is_none()
            && self
                .advanced
                .remove_chapters
                .as_deref()
                .is_none_or(|value| value.trim().is_empty())
            && self.advanced.sponsor_remove.is_empty()
    }

    pub fn clip_ranges(&self) -> Vec<crate::clips::ClipRange> {
        if self.clips.is_empty() {
            self.start
                .zip(self.end)
                .map(|(start, end)| crate::clips::ClipRange { start, end })
                .into_iter()
                .collect()
        } else {
            self.clips.clone()
        }
    }

    pub fn wants_video(&self) -> bool {
        self.mode == Mode::Video || (self.mode == Mode::Pack && self.pack_video)
    }

    pub fn supports_audio_preference(&self) -> bool {
        (self.wants_video() || self.mode == Mode::Audio)
            && self.advanced.format_selector().is_none()
    }

    pub fn active_audio_preference(&self) -> Option<&audio_preference::AudioPreference> {
        (self.supports_audio_preference() && !self.audio_preference.is_empty())
            .then_some(&self.audio_preference)
    }

    pub(crate) fn allows_silent_video(&self) -> bool {
        self.allow_silent_video
            && self.wants_video()
            && self.advanced.format_selector().is_none()
            && !self.wants_pack_audio()
            && !self.transcribe_fallback
            && self.after_download_transcription.is_none()
            && self.active_audio_preference().is_none_or(|preference| {
                preference.fallback != audio_preference::Fallback::Required
            })
    }

    pub fn active_video_codec_preference(&self) -> Option<VideoCodecPreference> {
        self.video_codec_preference
            .filter(|_| self.wants_video() && self.advanced.format_selector().is_none())
    }

    pub(crate) fn active_video_picture_preference(&self) -> Option<video_picture::Preference> {
        (self.wants_video()
            && self.advanced.format_selector().is_none()
            && !self.video_picture_preference.is_empty())
        .then_some(self.video_picture_preference)
    }

    pub fn wants_pack_audio(&self) -> bool {
        self.mode == Mode::Pack && self.pack_video && self.pack_audio
    }

    pub fn uses_original_media(&self) -> bool {
        (self.wants_video() && self.container == crate::original_media::VIDEO_CONTAINER)
            || (self.mode == Mode::Audio
                && self.audio_format == crate::original_media::AUDIO_FORMAT)
    }

    pub fn tracks_actual_media_files(&self) -> bool {
        self.uses_original_media()
            || self.keep_audio_source
            || (self.mode == Mode::Audio && (self.audio_format == "best" || self.has_clips()))
            || self.wants_pack_audio()
            || !self.hls_sections.is_empty()
    }

    pub fn wants_subtitles(&self) -> bool {
        self.saves_subtitle_sidecars() || self.advanced.embed_subtitles
    }

    pub(crate) fn exports_only_subtitles(&self) -> bool {
        self.mode == Mode::Subs
            || (self.mode == Mode::Pack
                && self.pack_subtitles
                && !(self.pack_video
                    || self.pack_cover
                    || self.pack_description
                    || self.advanced.writes_standalone_sidecars()))
    }

    pub(crate) fn needs_transcription(&self, subtitles_selected: bool) -> bool {
        self.wants_subtitles() && !subtitles_selected && self.transcribe_fallback
    }

    pub fn saves_subtitle_sidecars(&self) -> bool {
        self.mode == Mode::Subs
            || (self.mode == Mode::Video && self.include_subtitles)
            || (self.mode == Mode::Pack && self.pack_subtitles)
    }

    pub fn saves_native_subtitles(&self) -> bool {
        self.saves_subtitle_sidecars() && self.subtitle_format == crate::subtitle_formats::ORIGINAL
    }

    pub fn subtitle_selection(&self) -> SubtitleSelection<'_> {
        if !self.subtitle_tracks.is_empty() {
            return SubtitleSelection::Tracks(self.subtitle_tracks.iter().collect());
        }
        match self.subtitle_language.as_deref() {
            Some("@manual") => SubtitleSelection::AllManual,
            Some(language) => SubtitleSelection::Language(language),
            None => self
                .subtitle_preference
                .as_ref()
                .map_or(SubtitleSelection::Preferred, SubtitleSelection::Priority),
        }
    }

    pub fn wants_cover(&self) -> bool {
        self.mode == Mode::Cover
            || (self.mode == Mode::Video && self.include_cover)
            || (self.mode == Mode::Pack && self.pack_cover)
    }

    pub fn wants_description(&self) -> bool {
        self.mode == Mode::Pack && self.pack_description
    }

    pub fn advanced_target(&self) -> crate::advanced::Target<'_> {
        use crate::advanced::Target;
        if self.wants_video() {
            Target::Video {
                container: &self.container,
                clipping: self.has_clips(),
                subtitle_format: &self.subtitle_format,
            }
        } else if self.mode == Mode::Audio {
            Target::Audio {
                format: &self.audio_format,
                clipping: self.has_clips(),
            }
        } else {
            Target::Sidecars
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Waiting,
    Downloading,
    Processing,
    Paused,
    Failed,
    Archived,
    Filtered,
    Limited,
    Done,
}

impl Status {
    pub fn running(self) -> bool {
        matches!(self, Self::Downloading | Self::Processing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DownloadStepKind {
    Video,
    Audio,
    Subtitle,
    Track,
    Merging,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadStep {
    pub kind: DownloadStepKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<TrackPosition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackPosition {
    pub index: usize,
    pub total: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MissingAttachment {
    Subtitle,
    EmbeddedSubtitles,
    Cover,
    Description,
}

impl MissingAttachment {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Subtitle => "字幕文件",
            Self::EmbeddedSubtitles => "内嵌字幕",
            Self::Cover => "封面文件",
            Self::Description => "简介",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MissingSubtitleTrack {
    pub(crate) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) automatic: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) file_only: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub item: MediaItem,
    pub options: DownloadOptions,
    pub status: Status,
    pub destination: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging_folder: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_existing_destination: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waiting_for_destination: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub publish_pending: bool,
    pub output_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relocated_directory: Option<String>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<crate::diagnostics::DiagnosticTrace>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) failure_summary: Option<crate::diagnostics::FailureSummary>,
    pub progress: Option<f64>,
    pub speed: Option<f64>,
    pub eta: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_step: Option<DownloadStep>,
    #[serde(default)]
    pub recording_seconds: Option<f64>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) next_live_check_at: Option<u64>,
    #[serde(default)]
    pub scheduled_at: Option<u64>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub waiting_for_site_download_limit: Option<usize>,
    #[serde(
        default,
        skip_deserializing,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub waiting_for_site_recovery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rate_limit_retry_used: bool,
    #[serde(default, skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) site_limit_retry_available: bool,
    #[serde(default, skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) network_retry_available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) network_retry: Option<crate::network_retry::Retry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_time: Option<crate::file_times::PublicationTime>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_issues: Vec<crate::media_fixup::Issue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) missing_attachments: Vec<MissingAttachment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) missing_subtitle_tracks: Vec<MissingSubtitleTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachment_recovery_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped_fragments: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) video_audio: BTreeMap<String, crate::saved_video_audio::Check>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_archive: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_files: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) subtitle_translations: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) bilingual_subtitle_translations: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) subtitle_translation_tracks: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transcription_files: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) transcription_sources: BTreeMap<String, TranscriptionSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) automatic_transcription: Option<crate::automatic_transcription::State>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub(crate) automatic_transcription_checkpoints:
        std::collections::BTreeMap<String, crate::automatic_transcription::Checkpoint>,
    #[serde(default, skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) automatic_transcription_progress: Option<crate::batch_transcription::Progress>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_result: Option<crate::size_limits::SizeResult>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ignore_size_limits: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_merge: Option<BatchMerge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscription_origins: Vec<SubscriptionOrigin>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct TranscriptionSource {
    pub(crate) name: String,
    pub(crate) stamp: Option<crate::automatic_transcription::SourceStamp>,
    #[serde(rename = "audioStream", default, skip_serializing_if = "Option::is_none")]
    pub(crate) audio_stream: Option<usize>,
}

impl Task {
    pub(crate) fn belongs_to_subscription(&self, id: &str) -> bool {
        self.subscription_origins
            .iter()
            .any(|origin| origin.id == id)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubscriptionOrigin {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BatchMerge {
    pub mode: crate::history_merge::MergeMode,
    pub inputs: Vec<String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchMergeRequest {
    pub mode: crate::history_merge::MergeMode,
    pub title: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DownloadBatch {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_limit: Option<u8>,
    pub failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub completed: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_on_archive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_boundary: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_on_filtered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_boundary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub submission: Option<BatchSubmission>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BatchSubmission {
    pub at: u64,
    pub queued: usize,
    pub skipped: usize,
    pub reused: usize,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

impl DownloadBatch {
    pub(crate) fn keeps_order(&self) -> bool {
        self.stop_on_archive || self.stop_on_filtered
    }

    pub(crate) fn stopped(&self) -> bool {
        self.archive_boundary.is_some()
            || self.filter_boundary.is_some()
            || self.remaining_successes() == 0
            || self
                .failure_limit
                .is_some_and(|limit| self.failures >= u32::from(limit))
    }

    pub(crate) fn remaining_successes(&self) -> u32 {
        self.success_limit
            .map_or(u32::MAX, |limit| limit.saturating_sub(self.completed))
    }

    pub(crate) fn slots(&self) -> u32 {
        if self.stopped() {
            return 0;
        }
        if self.keeps_order() {
            return 1;
        }
        let remaining_failures = self.failure_limit.map_or(u32::MAX, |limit| {
            u32::from(limit).saturating_sub(self.failures)
        });
        self.remaining_successes().min(remaining_failures)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub destination: String,
    pub concurrency: usize,
    #[serde(default)]
    pub connection: crate::connection::Connection,
    #[serde(default)]
    pub transcription: crate::transcription::TranscriptionSettings,
    #[serde(default)]
    pub folder_by: FolderBy,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderBy {
    #[default]
    Flat,
    Source,
    Author,
    SourceAuthor,
    SourcePlaylist,
    PublicationMonth,
    Custom(Vec<FolderPart>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FolderPart {
    Source,
    Author,
    Playlist,
    PublicationYear,
    PublicationMonth,
    PublicationDate,
    Named(String),
}

impl FolderBy {
    fn validate(&self) -> Result<(), String> {
        let Self::Custom(parts) = self else {
            return Ok(());
        };
        if !(1..=4).contains(&parts.len()) {
            return Err("自定义归类需要 1 到 4 级文件夹".into());
        }
        for part in parts {
            if let FolderPart::Named(name) = part {
                if name.is_empty() || crate::engine::safe_component(name) != *name {
                    return Err("请输入有效的单级目录名，最多 120 字节，不含路径或保留字符".into());
                }
            }
        }
        Ok(())
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        self.connection.validate()?;
        self.transcription.validate()?;
        self.folder_by.validate()?;
        if !Path::new(&self.destination).is_absolute() {
            return Err("请选择绝对路径作为保存位置".into());
        }
        if !(1..=4).contains(&self.concurrency) {
            return Err("同时下载任务数应为 1 到 4".into());
        }
        crate::output_folders::create_destination(Path::new(&self.destination))
            .map_err(|error| format!("无法创建保存目录。{error}"))
    }
}

pub(crate) fn validate_selected_directory(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("请选择使用绝对路径的保存文件夹".into());
    }
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err("所选保存位置须为文件夹".into()),
        Err(error) => Err(format!("无法访问所选保存文件夹。{error}")),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub tasks: Vec<Task>,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        rename = "downloadBatches"
    )]
    pub(crate) download_batches: BTreeMap<String, DownloadBatch>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) subscriptions: Vec<crate::subscriptions::Subscription>,
    #[serde(
        default,
        skip_serializing_if = "crate::site_limits::SiteLimits::is_empty"
    )]
    pub(crate) site_limits: crate::site_limits::SiteLimits,
    pub settings: Settings,
    pub paused: bool,
    #[serde(
        default,
        rename = "preventIdleSleep",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) prevent_idle_sleep: bool,
    #[serde(
        default,
        rename = "taskNotifications",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) task_notifications: bool,
    #[serde(
        rename = "sleepRequest",
        skip_deserializing,
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) sleep_request: Option<crate::power::RequestStatus>,
}

pub fn web_url(input: &str) -> Option<Url> {
    let mut url = Url::parse(input.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    if matches!(url.host_str(), Some("douyin.com" | "www.douyin.com"))
        && url.port().is_none()
        && matches!(url.path(), "/jingxuan" | "/jingxuan/")
    {
        let mut ids = url.query_pairs().filter(|(key, _)| key == "modal_id");
        if let Some((_, id)) = ids.next().filter(|(_, id)| {
            (1..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
        }) {
            if ids.next().is_none() {
                return Url::parse(&format!("https://www.douyin.com/video/{id}")).ok();
            }
        }
    }
    if is_bilibili_favorites_page(&url) {
        // The favorites extractor expects fid to be the first query parameter.
        let first_id = url
            .query()
            .and_then(|query| query.split('&').next())
            .and_then(|parameter| parameter.strip_prefix("fid="));
        if let Some(id) = bilibili_favorites_id(&url).filter(|id| Some(id.as_ref()) != first_id) {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("fid", &id)
                .extend_pairs(url.query_pairs().filter(|(key, _)| key != "fid"))
                .finish();
            url.set_query(Some(&query));
        }
    }
    Some(url)
}

pub(crate) fn is_bilibili_favorites_page(url: &Url) -> bool {
    url.host_str() == Some("space.bilibili.com")
        && url.port().is_none()
        && url
            .path()
            .strip_suffix('/')
            .unwrap_or(url.path())
            .strip_prefix('/')
            .and_then(|path| path.strip_suffix("/favlist"))
            .is_some_and(|user| !user.is_empty() && user.bytes().all(|byte| byte.is_ascii_digit()))
}

pub(crate) fn bilibili_favorites_id(url: &Url) -> Option<Cow<'_, str>> {
    let mut ids = url.query_pairs().filter(|(key, _)| key == "fid");
    let (_, id) = ids.next()?;
    ((1..=20).contains(&id.len())
        && id.bytes().all(|byte| byte.is_ascii_digit())
        && id.bytes().any(|byte| byte != b'0')
        && ids.next().is_none())
        .then_some(id)
}

#[cfg(test)]
mod web_url_tests {
    use super::*;

    #[test]
    fn bilibili_favorites_normalize_query_order_and_preserve_other_links() {
        let reordered = "https://space.bilibili.com/1234/favlist/?ftype=create&fid=5678&tab=recent#list";
        let normalized = "https://space.bilibili.com/1234/favlist/?fid=5678&ftype=create&tab=recent#list";
        assert_eq!(web_url(reordered).unwrap().as_str(), normalized);
        assert_eq!(web_url(normalized).unwrap().as_str(), normalized);
        let encoded = "https://space.bilibili.com/1234/favlist/?fid=%35678&ftype=create&tab=recent#list";
        assert_eq!(web_url(encoded).unwrap().as_str(), normalized);
        for address in [
            "https://space.bilibili.com/1234/favlist?ftype=create&fid=123&fid=5678",
            "https://space.bilibili.com/1234/favlist?ftype=create&fid=0",
            "https://space.bilibili.com/1234/favlist?ftype=create&fid=12x",
        ] {
            let url = web_url(address).unwrap();
            assert_eq!(url.as_str(), address);
            assert!(is_bilibili_favorites_page(&url));
            assert!(bilibili_favorites_id(&url).is_none());
        }
        for address in [
            "https://space.bilibili.com.example.test/1234/favlist?ftype=create&fid=5678",
            "https://space.bilibili.com:8443/1234/favlist?ftype=create&fid=5678",
            "https://www.bilibili.com/list/ml5678?bvid=BVfixture&oid=20",
            "https://space.bilibili.com/1234/video?ftype=create&fid=5678",
        ] {
            let url = web_url(address).unwrap();
            assert_eq!(url.as_str(), address);
            assert!(!is_bilibili_favorites_page(&url));
        }
    }
}
