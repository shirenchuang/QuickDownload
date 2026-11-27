use crate::model::{MediaItem, MAX_SAFE_JSON_INTEGER};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

pub(crate) const MAX_KEYWORD_LENGTH: usize = 80;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaMetadataRules {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_views: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_views: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_likes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_likes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_comments: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_comments: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license_contains: Option<String>,
}

struct CountRange {
    field: &'static str,
    label: &'static str,
    min: Option<u64>,
    max: Option<u64>,
    value: fn(&MediaItem) -> Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetadataMatch {
    Match,
    BelowMinimum { label: &'static str, limit: u64 },
    AboveMaximum { label: &'static str, limit: u64 },
    LicenseMismatch,
    UnknownCount(&'static str),
    UnknownLicense,
}

impl MediaMetadataRules {
    fn counts(&self) -> [CountRange; 3] {
        [
            CountRange {
                field: "view_count",
                label: "播放量",
                min: self.min_views,
                max: self.max_views,
                value: |item| item.view_count,
            },
            CountRange {
                field: "like_count",
                label: "点赞量",
                min: self.min_likes,
                max: self.max_likes,
                value: |item| item.like_count,
            },
            CountRange {
                field: "comment_count",
                label: "评论量",
                min: self.min_comments,
                max: self.max_comments,
                value: |item| item.comment_count,
            },
        ]
    }

    pub(crate) fn has_counts(&self) -> bool {
        self.counts()
            .iter()
            .any(|range| range.min.is_some() || range.max.is_some())
    }

    pub(crate) fn has_extended_filters(&self) -> bool {
        self.min_likes.is_some()
            || self.max_likes.is_some()
            || self.min_comments.is_some()
            || self.max_comments.is_some()
            || self.license_keyword().is_some()
    }

    fn license_keyword(&self) -> Option<&str> {
        self.license_contains
            .as_deref()
            .map(str::trim)
            .filter(|term| !term.is_empty())
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        for range in self.counts() {
            validate_range(range.label, range.min, range.max)?;
        }
        if self
            .license_contains
            .as_deref()
            .is_some_and(invalid_keyword)
        {
            return Err("许可关键词须为 80 字符以内的单行文字。".into());
        }
        Ok(())
    }

    pub(crate) fn evaluate(&self, item: &MediaItem) -> MetadataMatch {
        let license = item
            .license
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty());
        let keyword = self.license_keyword();
        if keyword
            .zip(license)
            .is_some_and(|(term, value)| !value.to_lowercase().contains(&term.to_lowercase()))
        {
            return MetadataMatch::LicenseMismatch;
        }
        let mut missing = None;
        let mut below = None;
        for range in self.counts() {
            let label = range.label;
            if let Some(value) = (range.value)(item) {
                if let Some(limit) = range.max.filter(|&max| value > max) {
                    return MetadataMatch::AboveMaximum { label, limit };
                }
                if let Some(limit) = range.min.filter(|&min| value < min) {
                    below.get_or_insert(MetadataMatch::BelowMinimum { label, limit });
                }
            } else if range.min.is_some() || range.max.is_some() {
                missing.get_or_insert(MetadataMatch::UnknownCount(label));
            }
        }
        if let Some(below) = below {
            below
        } else if keyword.is_some() && license.is_none() {
            MetadataMatch::UnknownLicense
        } else {
            missing.unwrap_or(MetadataMatch::Match)
        }
    }

    pub(crate) fn conditions(&self, missing: &str) -> Vec<String> {
        let mut conditions = self
            .counts()
            .into_iter()
            .flat_map(|range| bound_conditions(range.field, range.min, range.max, missing))
            .collect::<Vec<_>>();
        if let Some(term) = self.license_keyword() {
            conditions.push(format!("license~='{}'", literal_pattern(term)));
        }
        conditions
    }
}

pub(crate) fn validate_range(
    label: &str,
    minimum: Option<u64>,
    maximum: Option<u64>,
) -> Result<(), String> {
    if [minimum, maximum]
        .into_iter()
        .flatten()
        .any(|value| value > MAX_SAFE_JSON_INTEGER)
    {
        return Err(format!("{label}超出可填写的整数范围。"));
    }
    if minimum.zip(maximum).is_some_and(|(min, max)| min > max) {
        return Err(format!("最小{label}不能超过最大{label}。"));
    }
    Ok(())
}

pub(crate) fn bound_conditions<'a>(
    field: &'a str,
    minimum: Option<u64>,
    maximum: Option<u64>,
    missing: &'a str,
) -> impl Iterator<Item = String> + 'a {
    [(minimum, ">="), (maximum, "<=")]
        .into_iter()
        .filter_map(move |(bound, op)| bound.map(|value| format!("{field}{op}{missing}{value}")))
}

pub(crate) fn invalid_keyword(term: &str) -> bool {
    term.trim().chars().count() > MAX_KEYWORD_LENGTH || term.chars().any(char::is_control)
}

pub(crate) fn literal_pattern(term: &str) -> String {
    // Escape both the match-filter syntax and Python's regular expression operators.
    let mut pattern = String::from("(?i)");
    for character in term.chars() {
        if r#"\.^$*+?{}[]()|&'""#.contains(character) {
            write!(&mut pattern, r"\x{:02x}", u32::from(character)).expect("write to String");
        } else {
            pattern.push(character);
        }
    }
    pattern
}
