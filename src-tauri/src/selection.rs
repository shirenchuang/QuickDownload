use crate::{
    media_metadata::{
        bound_conditions, invalid_keyword, literal_pattern, validate_range, MediaMetadataRules,
        ACCESS_CONDITION,
    },
    model::{
        valid_iso_date,
        source_subtitles,
        video_picture::{validate_resolution_floor, Orientation},
        MediaItem,
    },
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_FILTERS: usize = 6;
const MAX_FILTER_LENGTH: usize = 240;
const DOWNLOAD_PREFIX: &str = "[download] ";
pub const ACCEPTED_PREFIX: &str = "QD_SELECTION_ACCEPTED ";
pub const ACCEPTED_TEMPLATE: &str = "video:QD_SELECTION_ACCEPTED %(id)j";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SelectionRules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_through: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_days: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_age: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_duration_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_duration_seconds: Option<u64>,
    #[serde(flatten)]
    pub metadata: MediaMetadataRules,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_excludes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description_contains: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description_excludes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_filter: Option<LiveFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orientation: Option<Orientation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_source_resolution: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_subtitle_filter: Option<source_subtitles::Rule>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_unknown_orientation: bool,
    #[serde(skip_serializing_if = "MissingMetadata::is_allow")]
    pub missing_metadata: MissingMetadata,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LiveFilter {
    OnDemand,
    Replay,
    Live,
}

impl LiveFilter {
    fn condition(self) -> &'static str {
        match self {
            Self::OnDemand => "live_status~=?'^(?:not_live|was_live)$'",
            Self::Replay => "live_status='was_live'",
            Self::Live => "live_status='is_live'",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MissingMetadata {
    #[default]
    Allow,
    Skip,
}

impl MissingMetadata {
    fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rejection {
    Date,
    Age,
    Metadata,
    MetadataAndRules,
    Rules,
    Content,
    ContentAndRules,
    SourceMetadata,
    RestrictedSource,
    Orientation,
    OrientationAndRules,
    SourceResolution,
    SourceResolutionAndRules,
    SubtitleLanguage,
    SourceSubtitles,
}

impl Rejection {
    pub fn message(self) -> &'static str {
        match self {
            Self::Date => "发布日期超出了下载筛选范围。",
            Self::Age => "来源标注的年龄分级高于设定值。",
            Self::Metadata => "时长或播放量不符合下载筛选条件。",
            Self::MetadataAndRules => "媒体信息不符合时长、播放量或自定义表达式的筛选条件。",
            Self::Rules => "媒体信息未满足任何一条下载筛选表达式。",
            Self::Content => "标题、简介、发布者或直播状态不符合下载筛选条件。",
            Self::ContentAndRules => "媒体信息不符合内容筛选、数值范围或自定义表达式的组合条件。",
            Self::SourceMetadata => "作品未通过互动量、来源许可、访问条件或其他下载筛选。",
            Self::RestrictedSource => "来源标注此作品需要访问权限，已按筛选跳过。",
            Self::Orientation => "来源画面方向不符，或无法确认尺寸。",
            Self::OrientationAndRules => "作品未通过画面方向或其他下载筛选条件。",
            Self::SourceResolution => "来源视频未达到最低分辨率，或无法确认尺寸。",
            Self::SourceResolutionAndRules => "作品未通过最低来源分辨率或其他下载筛选条件。",
            Self::SubtitleLanguage => "来源没有符合字幕语种优先级的可用字幕。",
            Self::SourceSubtitles => "来源字幕未通过下载筛选。",
        }
    }
}

impl SelectionRules {
    pub fn is_empty(&self) -> bool {
        !self.has_publication_filter()
            && self.max_age.is_none()
            && !self.has_metadata_bounds()
            && !self.metadata.has_extended_filters()
            && !self.has_content_filters()
            && self.orientation.is_none()
            && self.min_source_resolution.is_none()
            && self.source_subtitle_filter.is_none()
            && self.filters.is_empty()
    }

    fn has_publication_filter(&self) -> bool {
        self.recent_days.is_some() || self.date_from.is_some() || self.date_through.is_some()
    }

    fn content_terms(&self) -> [Option<&str>; 5] {
        [
            &self.title_contains,
            &self.title_excludes,
            &self.publisher_contains,
            &self.description_contains,
            &self.description_excludes,
        ]
        .map(|term| term.as_deref())
    }

    fn has_content_filters(&self) -> bool {
        self.live_filter.is_some()
            || self
                .content_terms()
                .into_iter()
                .flatten()
                .any(|term| !term.trim().is_empty())
    }

    fn has_metadata_bounds(&self) -> bool {
        self.min_duration_seconds.is_some()
            || self.max_duration_seconds.is_some()
            || self.metadata.has_counts()
    }

    pub fn validate(&self) -> Result<(), String> {
        crate::publication_dates::validate(
            self.date_from.as_deref(),
            self.date_through.as_deref(),
            self.recent_days,
        )?;
        if self.max_age.is_some_and(|age| age > 130) {
            return Err("最高年龄分级须在 0 到 130 之间。".into());
        }
        if self
            .content_terms()
            .into_iter()
            .flatten()
            .any(invalid_keyword)
        {
            return Err("标题、发布者和简介关键词须为 80 字符以内的单行文字。".into());
        }
        validate_range("时长", self.min_duration_seconds, self.max_duration_seconds)?;
        validate_resolution_floor(self.min_source_resolution)?;
        if let Some(rule) = &self.source_subtitle_filter {
            rule.validate()?;
        }
        self.metadata.validate()?;
        if self.filters.len() > MAX_FILTERS
            || self.filters.iter().any(|filter| {
                let trimmed = filter.trim();
                trimmed.is_empty()
                    || trimmed == "-"
                    || trimmed.chars().count() > MAX_FILTER_LENGTH
                    || filter.chars().any(char::is_control)
            })
        {
            return Err("最多填写 6 条筛选表达式，每条须为 240 字符以内的单行条件。".into());
        }
        Ok(())
    }

    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(days) = self.recent_days {
            // Keep the relative expression intact in the recipe and its deduplication key.
            arguments.push(format!("--dateafter=today-{}days", days.saturating_sub(1)));
            arguments.push("--datebefore=today".into());
        }
        for (option, date) in [
            ("--dateafter", &self.date_from),
            ("--datebefore", &self.date_through),
        ] {
            if let Some(date) = date {
                arguments.push(format!("{option}={}", date.replace('-', "")));
            }
        }
        if let Some(age) = self.max_age {
            arguments.push(format!("--age-limit={age}"));
        }
        let missing = if self.missing_metadata.is_allow() {
            "?"
        } else {
            ""
        };
        let mut metadata: Vec<_> = bound_conditions(
            "duration",
            self.min_duration_seconds,
            self.max_duration_seconds,
            missing,
        )
        .collect();
        metadata.extend(self.metadata.conditions(missing));
        let [include, exclude, publisher, description, excluded_description] =
            self.content_terms().map(|term| {
                term.map(str::trim)
                    .filter(|term| !term.is_empty())
                    .map(literal_pattern)
            });
        for (field, comparison, term) in [
            ("title", "~=", include),
            ("title", "!~=?", exclude),
            ("description", "~=", description),
            ("description", "!~=?", excluded_description),
        ] {
            if let Some(term) = term {
                metadata.push(format!("{field}{comparison}'{term}'"));
            }
        }
        if let Some(live_filter) = self.live_filter {
            metadata.push(live_filter.condition().into());
        }
        if let Some(orientation) = self.orientation {
            let value = match orientation {
                Orientation::Landscape => "landscape",
                Orientation::Portrait => "portrait",
                Orientation::Square => "square",
            };
            let unknown = if self.allow_unknown_orientation { "?" } else { "" };
            metadata.push(format!("__quickdownload_orientation={unknown}'{value}'"));
        }
        if let Some(edge) = self.min_source_resolution {
            metadata.push(format!("__quickdownload_source_resolution>={edge}"));
        }
        let common = metadata.join(" & ");
        let filters: BTreeSet<_> = self.filters.iter().map(|filter| filter.trim()).collect();
        // The uploader and channel can differ. Either one may match, with all
        // of the common conditions applied to every alternative.
        let authors = publisher.map_or_else(
            || vec![String::new()],
            |pattern| {
                vec![
                    format!("uploader~='{pattern}'"),
                    format!("channel~='{pattern}'"),
                ]
            },
        );
        for expression in filters
            .iter()
            .copied()
            .chain(filters.is_empty().then_some(""))
        {
            for author in &authors {
                let condition = [common.as_str(), author.as_str(), expression]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" & ");
                if !condition.is_empty() {
                    arguments.push(format!("--match-filters={condition}"));
                }
            }
        }
        arguments
    }

    pub(crate) fn media_arguments(&self, item: &crate::model::MediaItem) -> Vec<String> {
        let mut arguments = self.arguments();
        if self.recent_days.is_some() {
            if let Some(date) = item
                .published_on
                .as_deref()
                .filter(|date| valid_iso_date(date))
            {
                // A direct media link can lose the publication date from its parent feed.
                let fallback = date.replace('-', "");
                arguments.push(format!(
                    "--parse-metadata=pre_process:%(upload_date,release_date|{fallback})s:upload_date"
                ));
            }
        }
        arguments
    }

    pub(crate) fn known_rejection(&self, item: &MediaItem) -> Option<Rejection> {
        self.metadata
            .restricted_availability(item)
            .map(|_| Rejection::RestrictedSource)
    }

    pub fn rejection(&self, line: &str) -> Option<Rejection> {
        let message = line.strip_prefix(DOWNLOAD_PREFIX)?;
        if self.has_publication_filter()
            && message
                .split_once(" upload date is not in range ")
                .is_some_and(|(date, _)| valid_iso_date(date))
        {
            return Some(Rejection::Date);
        }
        if self.max_age.is_some()
            && message.starts_with("Skipping \"")
            && message.ends_with("\" because it is age restricted")
        {
            return Some(Rejection::Age);
        }
        if let Some((_, condition)) = message
            .strip_suffix("), skipping ..")
            .and_then(|line| line.split_once(" does not pass filter ("))
        {
            if self.metadata.skip_restricted && condition == ACCESS_CONDITION {
                return Some(Rejection::RestrictedSource);
            }
            if self.min_source_resolution.is_some() {
                return Some(if self.orientation.is_some()
                    || self.has_content_filters()
                    || self.has_metadata_bounds()
                    || self.metadata.has_extended_filters()
                    || !self.filters.is_empty()
                {
                    Rejection::SourceResolutionAndRules
                } else {
                    Rejection::SourceResolution
                });
            }
            if self.orientation.is_some() {
                return Some(if self.has_content_filters()
                    || self.has_metadata_bounds()
                    || self.metadata.has_extended_filters()
                    || !self.filters.is_empty()
                {
                    Rejection::OrientationAndRules
                } else {
                    Rejection::Orientation
                });
            }
            if self.metadata.has_extended_filters() {
                return Some(Rejection::SourceMetadata);
            }
            if self.has_content_filters() {
                return Some(if self.has_metadata_bounds() || !self.filters.is_empty() {
                    Rejection::ContentAndRules
                } else {
                    Rejection::Content
                });
            }
            return match (self.has_metadata_bounds(), self.filters.is_empty()) {
                (true, true) => Some(Rejection::Metadata),
                (true, false) => Some(Rejection::MetadataAndRules),
                (false, false) => Some(Rejection::Rules),
                (false, true) => None,
            };
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{media_metadata::MAX_KEYWORD_LENGTH, model::MAX_SAFE_JSON_INTEGER};

    #[test]
    fn source_resolution_floor_round_trips_and_filters_each_manual_alternative() {
        let value = serde_json::json!({
            "minSourceResolution": 1080,
            "filters": ["!is_live", "view_count>=100"],
        });
        let mut rules: SelectionRules = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rules).unwrap(), value);
        assert!(!rules.is_empty());
        assert!(rules.validate().is_ok());
        assert_eq!(
            rules.arguments(),
            [
                "--match-filters=__quickdownload_source_resolution>=1080 & !is_live",
                "--match-filters=__quickdownload_source_resolution>=1080 & view_count>=100",
            ]
        );
        rules.min_source_resolution = Some(100);
        assert!(rules.validate().is_err());
    }

    #[test]
    fn content_conditions_apply_to_each_publisher_and_manual_alternative() {
        let value = serde_json::json!({
            "titleContains": " Q&A (访谈)'\u{005c} ",
            "titleExcludes": "[预告]+",
            "publisherContains": "A & B",
            "liveFilter": "replay",
            "minViews": 500,
            "filters": ["height >= 720", "!is_live"]
        });
        let mut rules: SelectionRules = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rules).unwrap(), value);
        assert!(rules.validate().is_ok());
        assert!(!rules.is_empty());
        let common = r"--match-filters=view_count>=?500 & title~='(?i)Q\x26A \x28访谈\x29\x27\x5c' & title!~=?'(?i)\x5b预告\x5d\x2b' & live_status='was_live' & ";
        assert_eq!(
            rules.arguments(),
            [
                format!(r"{common}uploader~='(?i)A \x26 B' & !is_live"),
                format!(r"{common}channel~='(?i)A \x26 B' & !is_live"),
                format!(r"{common}uploader~='(?i)A \x26 B' & height >= 720"),
                format!(r"{common}channel~='(?i)A \x26 B' & height >= 720"),
            ]
        );
        rules.title_contains = Some("a\nb".into());
        assert!(rules.validate().is_err());
        rules.title_contains = Some("字".repeat(MAX_KEYWORD_LENGTH + 1));
        assert!(rules.validate().is_err());
        let whitespace_only = SelectionRules {
            title_contains: Some("　 ".into()),
            ..Default::default()
        };
        assert!(whitespace_only.is_empty() && whitespace_only.arguments().is_empty());
    }

    #[test]
    fn description_filters_round_trip_and_escape_control_syntax() {
        let value = serde_json::json!({
            "descriptionContains": " [A&B] '课程' + ",
            "descriptionExcludes": "预告"
        });
        let mut rules: SelectionRules = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rules).unwrap(), value);
        assert!(!rules.is_empty());
        assert!(rules.validate().is_ok());
        assert_eq!(
            rules.arguments(),
            [
                r"--match-filters=description~='(?i)\x5bA\x26B\x5d \x27课程\x27 \x2b' & description!~=?'(?i)预告'"
            ]
        );
        rules.description_excludes = Some("词\n语".into());
        assert!(rules.validate().is_err());
        rules.description_excludes = None;
        rules.description_contains = Some("字".repeat(MAX_KEYWORD_LENGTH + 1));
        assert!(rules.validate().is_err());
    }

    #[test]
    fn preview_and_worker_use_canonical_noninteractive_arguments() {
        let mut rules: SelectionRules = serde_json::from_value(serde_json::json!({
            "dateFrom": "2024-02-29", "dateThrough": "2024-02-29", "maxAge": 0,
            "filters": [" duration <= 240 ", "!is_live", "duration <= 240"]
        }))
        .unwrap();
        assert!(rules.validate().is_ok());
        assert_eq!(
            rules.arguments(),
            [
                "--dateafter=20240229",
                "--datebefore=20240229",
                "--age-limit=0",
                "--match-filters=!is_live",
                "--match-filters=duration <= 240"
            ]
        );
        assert_eq!(
            rules.rejection(
                "[download] 2023-06-01 upload date is not in range 2024-02-29 - 2024-02-29"
            ),
            Some(Rejection::Date)
        );
        assert_eq!(
            rules.rejection("[download] Skipping \"A clip\" because it is age restricted"),
            Some(Rejection::Age)
        );
        assert!(rules
            .rejection("ERROR: [download] A clip does not pass filter (!is_live), skipping ..")
            .is_none());
        rules.filters.push(" - ".into());
        assert!(rules.validate().is_err());
    }

    #[test]
    fn recent_dates_stay_relative_in_saved_recipes_and_validate_the_range() {
        let value = serde_json::json!({"recentDays": 7});
        let mut rules: SelectionRules = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rules).unwrap(), value);
        assert!(rules.validate().is_ok());
        assert!(!rules.is_empty());
        assert_eq!(
            rules.arguments(),
            ["--dateafter=today-6days", "--datebefore=today"]
        );
        assert_eq!(
            rules.rejection(
                "[download] 2024-01-01 upload date is not in range 2026-11-15 - 2026-11-21"
            ),
            Some(Rejection::Date)
        );
        rules.recent_days = Some(1);
        assert_eq!(
            rules.arguments(),
            ["--dateafter=today-0days", "--datebefore=today"]
        );
        rules.date_from = Some("2024-01-01".into());
        assert!(rules.validate().is_err());
        rules.date_from = None;
        for invalid in [0, 3651] {
            rules.recent_days = Some(invalid);
            assert!(rules.validate().is_err());
        }
    }

    #[test]
    fn metadata_bounds_round_trip_and_apply_to_every_alternative() {
        let value = serde_json::json!({
            "minDurationSeconds": 0, "maxDurationSeconds": 60, "minViews": 1000,
            "missingMetadata": "skip", "filters": ["title ^= 'Interview'", "!is_live"]
        });
        let mut rules: SelectionRules = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&rules).unwrap(), value);
        assert!(!rules.is_empty());
        assert!(rules.validate().is_ok());
        assert_eq!(
            rules.arguments(),
            [
                "--match-filters=duration>=0 & duration<=60 & view_count>=1000 & !is_live",
                "--match-filters=duration>=0 & duration<=60 & view_count>=1000 & title ^= 'Interview'",
            ]
        );
        rules.filters.clear();
        rules.missing_metadata = MissingMetadata::Allow;
        assert_eq!(
            rules.arguments(),
            ["--match-filters=duration>=?0 & duration<=?60 & view_count>=?1000"]
        );
        rules.metadata.max_views = Some(999);
        assert!(rules.validate().is_err());
        rules.metadata.max_views = Some(MAX_SAFE_JSON_INTEGER + 1);
        assert!(rules.validate().is_err());
        let policy_only = SelectionRules {
            missing_metadata: MissingMetadata::Skip,
            ..Default::default()
        };
        assert!(policy_only.is_empty() && policy_only.arguments().is_empty());
    }
}
