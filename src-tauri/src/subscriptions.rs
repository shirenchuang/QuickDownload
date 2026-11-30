use crate::media_metadata::{invalid_keyword, MediaMetadataRules, MetadataMatch};
use crate::model::video_picture::{validate_resolution_floor, Orientation};
use crate::model::source_subtitles;
use crate::model::{web_url, Analysis, DownloadOptions, MediaItem};
use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashSet,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) mod destination;
pub(crate) mod live;
pub(crate) mod subtitles;

const FULL_SCAN_INTERVAL: u64 = 24 * 60 * 60;
pub(crate) const MAX_SUBSCRIPTIONS: usize = 50;
pub(crate) const MAX_CHECKED_ITEMS: usize = 5000;

pub(crate) fn checked_item_key(identity: &str) -> String {
    hex::encode(Sha256::digest(identity.as_bytes()))
}

pub(crate) fn is_checked_item_key(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SubscriptionRules {
    pub scan_limit: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_after_known: Option<u32>,
    pub include_titles: String,
    pub exclude_titles: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description_excludes: Option<String>,
    pub min_duration: Option<u32>,
    pub max_duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_source_resolution: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_subtitle_filter: Option<source_subtitles::Rule>,
    pub published_after: Option<String>,
    pub published_before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_days: Option<u16>,
    pub include_unknown: bool,
    #[serde(flatten)]
    pub metadata: MediaMetadataRules,
    #[serde(skip_serializing_if = "live::Policy::is_default")]
    pub live_policy: live::Policy,
}

impl Default for SubscriptionRules {
    fn default() -> Self {
        Self {
            scan_limit: 100,
            stop_after_known: None,
            include_titles: String::new(),
            exclude_titles: String::new(),
            description_contains: None,
            description_excludes: None,
            min_duration: None,
            max_duration: None,
            orientation: None,
            min_source_resolution: None,
            source_subtitle_filter: None,
            published_after: None,
            published_before: None,
            recent_days: None,
            include_unknown: false,
            metadata: MediaMetadataRules::default(),
            live_policy: live::Policy::OnAir,
        }
    }
}

impl SubscriptionRules {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=1000).contains(&self.scan_limit) {
            return Err("扫描范围须在 1 到 1000 项之间".into());
        }
        if self
            .stop_after_known
            .is_some_and(|count| !(1..=self.scan_limit).contains(&count))
        {
            return Err("提前结束的连续已检查项数须在 1 到扫描范围之间".into());
        }
        if self.include_titles.chars().count() > 200 || self.exclude_titles.chars().count() > 200 {
            return Err("标题关键词最多 200 个字符".into());
        }
        if [&self.description_contains, &self.description_excludes]
            .into_iter()
            .filter_map(|keyword| keyword.as_deref())
            .any(invalid_keyword)
        {
            return Err("简介关键词须为 80 字符以内的单行文字。".into());
        }
        if [self.min_duration, self.max_duration]
            .into_iter()
            .flatten()
            .any(|value| value == 0 || value > 31_536_000)
            || self
                .min_duration
                .zip(self.max_duration)
                .is_some_and(|(min, max)| min > max)
        {
            return Err("请输入有效的时长范围".into());
        }
        self.metadata.validate()?;
        validate_resolution_floor(self.min_source_resolution)?;
        if let Some(rule) = &self.source_subtitle_filter {
            rule.validate()?;
        }
        crate::publication_dates::validate(
            self.published_after.as_deref(),
            self.published_before.as_deref(),
            self.recent_days,
        )
    }

    fn title_issue(&self, title: &str) -> Option<RuleIssue<'_>> {
        let title = title.to_lowercase();
        let matches = |value: &str| title.contains(value.to_lowercase().as_str());
        let mut include = title_terms(&self.include_titles).peekable();
        if include.peek().is_some() && !include.any(matches) {
            return Some(RuleIssue::MissingTitleKeyword);
        }
        title_terms(&self.exclude_titles)
            .find(|term| matches(term))
            .map(RuleIssue::ExcludedTitleKeyword)
    }

    fn description_terms(&self) -> [Option<&str>; 2] {
        [&self.description_contains, &self.description_excludes].map(|term| {
            term.as_deref()
                .map(str::trim)
                .filter(|term| !term.is_empty())
        })
    }

    fn description_issue(&self, description: Option<&str>) -> Option<RuleIssue<'_>> {
        let [include, exclude] = self.description_terms();
        if include.is_none() && exclude.is_none() {
            return None;
        }
        let Some(description) = description else {
            return include.map(|_| RuleIssue::UnknownDescription);
        };
        let text = description.to_lowercase();
        if let Some(term) = exclude.filter(|term| text.contains(&term.to_lowercase())) {
            return Some(RuleIssue::ExcludedDescriptionKeyword(term));
        }
        include
            .filter(|term| !text.contains(&term.to_lowercase()))
            .map(|_| RuleIssue::MissingDescriptionKeyword)
    }

    pub(crate) fn matcher(&self, today: NaiveDate) -> SubscriptionMatcher<'_> {
        let (published_after, published_before) = match self.recent_days {
            Some(days) => {
                let first = today
                    .checked_sub_days(Days::new(u64::from(days.saturating_sub(1))))
                    .unwrap_or(NaiveDate::MIN);
                (
                    Some(Cow::Owned(first.to_string())),
                    Some(Cow::Owned(today.to_string())),
                )
            }
            None => (
                self.published_after.as_deref().map(Cow::Borrowed),
                self.published_before.as_deref().map(Cow::Borrowed),
            ),
        };
        SubscriptionMatcher {
            rules: self,
            published_after,
            published_before,
        }
    }
}

pub(crate) struct SubscriptionMatcher<'a> {
    rules: &'a SubscriptionRules,
    published_after: Option<Cow<'a, str>>,
    published_before: Option<Cow<'a, str>>,
}

enum RuleIssue<'a> {
    MissingTitleKeyword,
    ExcludedTitleKeyword(&'a str),
    MissingDescriptionKeyword,
    ExcludedDescriptionKeyword(&'a str),
    UnknownDescription,
    TooShort(u32),
    TooLong(u32),
    PublishedBefore(&'a str),
    PublishedAfter(&'a str),
    OrientationMismatch(Orientation),
    AudioOnly,
    UnknownDuration,
    UnknownDate,
    UnknownOrientation,
    ResolutionBelow(u16),
    UnknownResolution,
}

impl RuleIssue<'_> {
    fn explanation(&self) -> String {
        match self {
            Self::MissingTitleKeyword => "标题未包含要求的关键词".into(),
            Self::ExcludedTitleKeyword(term) => format!("标题含有排除词「{term}」"),
            Self::MissingDescriptionKeyword => "简介未包含要求的关键词".into(),
            Self::ExcludedDescriptionKeyword(term) => format!("简介含有排除词「{term}」"),
            Self::UnknownDescription => "来源未提供筛选所需的简介".into(),
            Self::TooShort(limit) => format!("时长少于 {limit} 秒"),
            Self::TooLong(limit) => format!("时长超过 {limit} 秒"),
            Self::PublishedBefore(limit) => format!("发布日期早于 {limit}"),
            Self::PublishedAfter(limit) => format!("发布日期晚于 {limit}"),
            Self::OrientationMismatch(orientation) => {
                format!("画面方向不符合「{}」", orientation.label())
            }
            Self::AudioOnly => "该条目仅有音频，无法匹配画面方向".into(),
            Self::UnknownDuration => "来源未提供筛选所需的时长".into(),
            Self::UnknownDate => "来源未提供筛选所需的发布日期".into(),
            Self::UnknownOrientation => "来源未提供筛选所需的画面方向".into(),
            Self::ResolutionBelow(limit) => format!("已确认的来源视频短边小于 {limit} 像素"),
            Self::UnknownResolution => "无法确认来源视频的分辨率".into(),
        }
    }
}

pub(crate) enum RuleDecision {
    Accept,
    Exclude(String),
    WaitEngagement(String),
}

impl SubscriptionMatcher<'_> {
    fn resolution_issue(&self, media: &MediaItem) -> Option<RuleIssue<'static>> {
        let limit = self.rules.min_source_resolution?;
        match media.source_short_edge() {
            Some(edge) if edge >= u32::from(limit) => None,
            Some(_) => Some(RuleIssue::ResolutionBelow(limit)),
            None => Some(RuleIssue::UnknownResolution),
        }
    }

    fn known_bound_issue(&self, media: &MediaItem) -> Option<RuleIssue<'_>> {
        let (duration, date) = (media.duration, media.published_on.as_deref());
        if let Some(limit) = self
            .rules
            .min_duration
            .filter(|&limit| duration.is_some_and(|seconds| seconds < f64::from(limit)))
        {
            return Some(RuleIssue::TooShort(limit));
        }
        if let Some(limit) = self
            .rules
            .max_duration
            .filter(|&limit| duration.is_some_and(|seconds| seconds > f64::from(limit)))
        {
            return Some(RuleIssue::TooLong(limit));
        }
        if let Some(limit) = self
            .published_after
            .as_deref()
            .filter(|&limit| date.is_some_and(|date| date < limit))
        {
            return Some(RuleIssue::PublishedBefore(limit));
        }
        if let Some(limit) = self
            .published_before
            .as_deref()
            .filter(|&limit| date.is_some_and(|date| date > limit))
        {
            return Some(RuleIssue::PublishedAfter(limit));
        }
        let required = self.rules.orientation?;
        if media.is_audio_only() {
            return Some(RuleIssue::AudioOnly);
        }
        media
            .video_orientation()
            .filter(|&orientation| orientation != required)
            .map(|_| RuleIssue::OrientationMismatch(required))
    }

    fn missing_bound(&self, media: &MediaItem) -> Option<RuleIssue<'static>> {
        if (self.rules.min_duration.is_some() || self.rules.max_duration.is_some())
            && media.duration.is_none()
        {
            return Some(RuleIssue::UnknownDuration);
        }
        if (self.published_after.is_some() || self.published_before.is_some())
            && media.published_on.is_none()
        {
            return Some(RuleIssue::UnknownDate);
        }
        (self.rules.orientation.is_some() && media.video_orientation().is_none())
            .then_some(RuleIssue::UnknownOrientation)
    }

    pub(crate) fn needs_metadata(&self, media: &MediaItem) -> bool {
        let description = media.source_description.as_deref();
        let needs_subtitles = self.rules.source_subtitle_filter.is_some() && media.source_subtitle_match.is_none();
        if (!media.is_flat && !needs_subtitles)
            || self.rules.title_issue(&media.title).is_some()
            || self.known_bound_issue(media).is_some()
            || description.is_some_and(|text| self.rules.description_issue(Some(text)).is_some())
        {
            return false;
        }
        let needs_description = description.is_none()
            && self
                .rules
                .description_terms()
                .into_iter()
                .any(|term| term.is_some());
        let assessment = self.rules.metadata.evaluate(media);
        match assessment {
            MetadataMatch::AboveMaximum { .. } | MetadataMatch::LicenseMismatch | MetadataMatch::Restricted(_) => false,
            MetadataMatch::BelowMinimum { .. } => needs_description || self.resolution_issue(media).is_some() || needs_subtitles,
            _ => {
                needs_description
                    || needs_subtitles
                    || self.missing_bound(media).is_some()
                    || self.resolution_issue(media).is_some()
                    || matches!(
                        assessment,
                        MetadataMatch::UnknownCount(_) | MetadataMatch::UnknownLicense
                    )
            }
        }
    }

    pub(crate) fn evaluate(&self, media: &MediaItem) -> RuleDecision {
        let issue = self
            .rules
            .title_issue(&media.title)
            .or_else(|| self.known_bound_issue(media))
            .or_else(|| {
                self.rules
                    .description_issue(media.source_description.as_deref())
            });
        let issue = if self.rules.include_unknown {
            issue
        } else {
            issue.or_else(|| self.missing_bound(media))
        };
        if let Some(issue) = issue.or_else(|| self.resolution_issue(media)) {
            return RuleDecision::Exclude(issue.explanation());
        }
        if self.rules.source_subtitle_filter.is_some() && media.source_subtitle_match != Some(true) {
            return RuleDecision::Exclude(crate::selection::Rejection::SourceSubtitles.message().into());
        }
        match self.rules.metadata.evaluate(media) {
            MetadataMatch::Match => RuleDecision::Accept,
            MetadataMatch::BelowMinimum { label, limit } => {
                RuleDecision::WaitEngagement(format!("{label}尚未达到 {limit}"))
            }
            MetadataMatch::AboveMaximum { label, limit } => {
                RuleDecision::Exclude(format!("{label}超过 {limit}"))
            }
            MetadataMatch::LicenseMismatch => {
                RuleDecision::Exclude("来源的许可标注不符合关键词".into())
            }
            MetadataMatch::Restricted(availability) => {
                RuleDecision::Exclude(format!("来源标注「{}」", availability.label()))
            }
            MetadataMatch::UnknownCount(_) if self.rules.include_unknown => RuleDecision::Accept,
            MetadataMatch::UnknownCount(label) => {
                RuleDecision::Exclude(format!("来源未提供筛选所需的{label}"))
            }
            MetadataMatch::UnknownLicense => {
                RuleDecision::Exclude("来源未提供筛选所需的许可标注".into())
            }
        }
    }

    pub(crate) fn awaits_publication(&self, media: &MediaItem) -> bool {
        self.rules.recent_days.is_some()
            && media
                .published_on
                .as_deref()
                .zip(self.published_before.as_deref())
                .is_some_and(|(date, through)| date > through)
    }
}

fn title_terms(value: &str) -> impl Iterator<Item = &str> {
    value
        .split([',', '，', '\n'])
        .map(str::trim)
        .filter(|term| !term.is_empty())
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSubscription {
    pub name: String,
    pub url: String,
    pub interval_minutes: u32,
    pub download_existing: bool,
    pub options: DownloadOptions,
    #[serde(default)]
    pub destination: destination::Destination,
    #[serde(default)]
    pub rules: SubscriptionRules,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "camelCase")]
pub enum SubscriptionScanEnd {
    KnownStreak { count: u32 },
    ScanLimit,
    SourceEnd,
    Incomplete,
}

impl SubscriptionScanEnd {
    pub(crate) fn completed_range(self) -> bool {
        matches!(self, Self::ScanLimit | Self::SourceEnd)
    }
}

pub(crate) struct SubscriptionScan {
    pub analysis: Analysis,
    pub scanned: usize,
    pub end: SubscriptionScanEnd,
    pub refreshed_waiting: HashSet<String>,
}

impl SubscriptionScan {
    pub(crate) fn new(analysis: Analysis, end: SubscriptionScanEnd) -> Self {
        Self {
            scanned: analysis.items.len(),
            analysis,
            end,
            refreshed_waiting: HashSet::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub interval_minutes: u32,
    pub download_existing: bool,
    pub options: DownloadOptions,
    #[serde(default, skip_serializing_if = "destination::Destination::is_default")]
    pub destination: destination::Destination,
    pub enabled: bool,
    pub initialized: bool,
    pub last_checked_at: Option<u64>,
    pub last_added: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub last_reused: usize,
    #[serde(default)]
    pub last_filtered: usize,
    #[serde(default)]
    pub last_below_engagement: usize,
    #[serde(default)]
    pub last_scanned: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scan_end: Option<SubscriptionScanEnd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_full_scan_at: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) retry_after_site_limit: bool,
    #[serde(default)]
    pub rules: SubscriptionRules,
    pub error: Option<String>,
    pub(crate) known_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) waiting_live: Vec<MediaItem>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionView {
    pub id: String,
    pub name: String,
    pub url: String,
    pub interval_minutes: u32,
    pub mode: crate::model::Mode,
    pub destination: destination::Destination,
    pub destination_path: String,
    pub supports_audio_preference: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_preference: Option<crate::model::audio_preference::AudioPreference>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_settings: Option<subtitles::View>,
    pub enabled: bool,
    pub initialized: bool,
    pub checking: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
    pub last_checked_at: Option<u64>,
    pub last_added: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub last_reused: usize,
    pub last_filtered: usize,
    pub last_below_engagement: usize,
    pub last_scanned: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub waiting_live_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_scan_end: Option<SubscriptionScanEnd>,
    pub rules: SubscriptionRules,
    pub error: Option<String>,
}

impl Subscription {
    pub(crate) fn replace_rules(&mut self, rules: SubscriptionRules, recheck_existing: bool) {
        let expand_scan = rules.scan_limit > self.rules.scan_limit;
        self.rules = rules;
        if self.rules.live_policy == live::Policy::Exclude {
            self.waiting_live.clear();
        }
        if recheck_existing {
            self.known_urls.clear();
            self.download_existing = true;
            self.initialized = false;
        } else if expand_scan {
            self.download_existing = false;
            self.initialized = false;
        }
        self.last_checked_at = None;
        self.last_added = 0;
        self.last_reused = 0;
        self.last_filtered = 0;
        self.last_below_engagement = 0;
        self.last_scanned = 0;
        self.last_scan_end = None;
        self.last_full_scan_at = None;
        self.retry_after_site_limit = false;
        self.error = None;
    }

    pub(crate) fn begin_check_result(&mut self, checked_at: u64, rate_limited: bool) {
        self.last_checked_at = Some(checked_at);
        self.retry_after_site_limit = rate_limited;
        self.last_added = 0;
        self.last_reused = 0;
        self.last_filtered = 0;
        self.last_below_engagement = 0;
        self.last_scanned = 0;
        self.last_scan_end = Some(SubscriptionScanEnd::Incomplete);
        self.error = None;
    }

    pub(crate) fn checked_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.known_urls.iter().map(|entry| {
            // Current libraries keep their original identities. Imported checkpoints use only hashes.
            if is_checked_item_key(entry) {
                entry.clone()
            } else {
                checked_item_key(entry)
            }
        })
    }

    pub fn new(input: NewSubscription) -> Result<Self, String> {
        let url = web_url(&input.url).ok_or("请输入有效的频道、合集、播放列表或 RSS 链接")?;
        if !(15..=1440).contains(&input.interval_minutes) {
            return Err("检查间隔应在 15 分钟到 24 小时之间".into());
        }
        input.options.validate()?;
        if input.options.mode == crate::model::Mode::Chat
            && crate::site_limits::site_for_url(url.as_str()).as_deref() != Some("youtube.com")
        {
            return Err("回放聊天订阅需要 YouTube 来源链接".into());
        }
        input.rules.validate()?;
        input.destination.validate()?;
        if input.options.has_clips() || !input.options.hls_sections.is_empty() {
            return Err("订阅只能使用适用于整条媒体的导出选项".into());
        }
        let raw_name = input.name.trim();
        let name = if raw_name.is_empty() {
            url.host_str().unwrap_or("订阅来源").to_owned()
        } else {
            raw_name.chars().take(100).collect()
        };
        Ok(Self {
            id: uuid::Uuid::new_v4().to_string(),
            name,
            url: url.to_string(),
            interval_minutes: input.interval_minutes,
            download_existing: input.download_existing,
            options: input.options,
            destination: input.destination,
            rules: input.rules,
            enabled: true,
            initialized: false,
            last_checked_at: None,
            last_added: 0,
            last_reused: 0,
            last_filtered: 0,
            last_below_engagement: 0,
            last_scanned: 0,
            last_scan_end: None,
            last_full_scan_at: None,
            retry_after_site_limit: false,
            error: None,
            known_urls: Vec::new(),
            waiting_live: Vec::new(),
        })
    }

    pub fn due(&self, now: u64) -> bool {
        self.enabled
            && (self.retry_after_site_limit
                || self.last_checked_at.is_none_or(|last| {
                    let seconds = if self.error.as_deref() == Some(destination::UNAVAILABLE) {
                        destination::CHECK_AGAIN_SECONDS
                    } else {
                        u64::from(self.interval_minutes) * 60
                    };
                    now.saturating_sub(last) >= seconds
                }))
    }

    pub(crate) fn stop_after_known(&self, now: u64) -> Option<u32> {
        self.rules.stop_after_known.filter(|&count| {
            (1..=self.rules.scan_limit).contains(&count)
                && self.initialized
                && self.known_urls.len() >= count as usize
                && self.last_scan_end != Some(SubscriptionScanEnd::Incomplete)
                && self
                    .last_full_scan_at
                    .and_then(|last| now.checked_sub(last))
                    .is_some_and(|elapsed| elapsed < FULL_SCAN_INTERVAL)
        })
    }

    pub(crate) fn destination_override(&self, default: &Path) -> Option<PathBuf> {
        self.destination.resolve(default, &self.name, &self.url)
    }

    pub fn view(
        &self,
        checking: bool,
        rate_limited_until: Option<u64>,
        default: &Path,
    ) -> SubscriptionView {
        SubscriptionView {
            id: self.id.clone(),
            name: self.name.clone(),
            url: self.url.clone(),
            interval_minutes: self.interval_minutes,
            mode: self.options.mode,
            destination: self.destination.clone(),
            destination_path: self
                .destination_override(default)
                .as_deref()
                .unwrap_or(default)
                .to_string_lossy()
                .into_owned(),
            supports_audio_preference: self.options.supports_audio_preference(),
            audio_preference: self
                .options
                .active_audio_preference()
                .map(|preference| preference.normalized()),
            subtitle_settings: subtitles::View::for_options(&self.options),
            enabled: self.enabled,
            initialized: self.initialized,
            checking,
            rate_limited_until,
            last_checked_at: self.last_checked_at,
            last_added: self.last_added,
            last_reused: self.last_reused,
            last_filtered: self.last_filtered,
            last_below_engagement: self.last_below_engagement,
            last_scanned: self.last_scanned,
            waiting_live_count: self.waiting_live.len(),
            last_scan_end: self.last_scan_end,
            rules: self.rules.clone(),
            error: self.error.clone(),
        }
    }
}

fn is_zero(count: &usize) -> bool {
    *count == 0
}

pub fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn description_rules_check_missing_metadata_and_keep_source_text_out_of_records() {
        let mut item: MediaItem = serde_json::from_value(serde_json::json!({
            "url": "https://example.test/work",
            "title": "主题访谈",
            "source": "测试来源",
            "heights": [],
            "subtitles": [],
            "isFlat": true
        }))
        .unwrap();
        let mut rules = SubscriptionRules {
            description_contains: Some(" [a&b] '课程' + ".into()),
            description_excludes: Some("预告".into()),
            include_unknown: true,
            ..Default::default()
        };
        let today = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
        let matcher = rules.matcher(today);
        assert!(matcher.needs_metadata(&item));
        assert!(
            matches!(matcher.evaluate(&item), RuleDecision::Exclude(reason)
            if reason == "来源未提供筛选所需的简介")
        );
        item.source_description = Some("主题 [A&B] '课程' + 正片\n可直接观看".into());
        assert!(!matcher.needs_metadata(&item));
        assert!(matches!(matcher.evaluate(&item), RuleDecision::Accept));
        assert!(!serde_json::to_string(&item).unwrap().contains("可直接观看"));
        item.source_description = Some("主题 [A&B] '课程' + 预告".into());
        assert!(
            matches!(matcher.evaluate(&item), RuleDecision::Exclude(reason)
            if reason == "简介含有排除词「预告」")
        );
        item.source_description = Some("其他专题".into());
        assert!(
            matches!(matcher.evaluate(&item), RuleDecision::Exclude(reason)
            if reason == "简介未包含要求的关键词")
        );
        item.source_description = None;
        rules.description_contains = None;
        assert!(rules.matcher(today).needs_metadata(&item));
        item.is_flat = false;
        assert!(!rules.matcher(today).needs_metadata(&item));
        assert!(matches!(
            rules.matcher(today).evaluate(&item),
            RuleDecision::Accept
        ));
        rules.metadata.min_likes = Some(10);
        item.like_count = Some(1);
        item.is_flat = true;
        assert!(rules.matcher(today).needs_metadata(&item));
        item.source_description = Some("正片".into());
        assert!(matches!(
            rules.matcher(today).evaluate(&item),
            RuleDecision::WaitEngagement(_)
        ));
        rules.description_excludes = Some("行\n内".into());
        assert!(rules.validate().is_err());
    }

    #[test]
    fn legacy_rules_default_to_no_early_stop_and_new_thresholds_respect_the_cap() {
        let mut rules: SubscriptionRules = serde_json::from_str(r#"{"scanLimit":30}"#).unwrap();
        assert!(rules.stop_after_known.is_none());
        assert!(!serde_json::to_value(&rules)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("stopAfterKnown"));
        for count in [0, 31] {
            rules.stop_after_known = Some(count);
            assert!(rules.validate().is_err());
        }
        rules.stop_after_known = Some(30);
        assert!(rules.validate().is_ok());
    }
}
