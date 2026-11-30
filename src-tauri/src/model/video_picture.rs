use super::Format;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

pub(crate) const UNAVAILABLE: &str = "未找到符合源画面规格的可用格式";
pub(crate) const COMBINED_UNAVAILABLE: &str =
    "未找到同时符合画面规格及所选编码或语言要求的可用格式";
pub(crate) const QUALITY_CAP_UNAVAILABLE: &str = "未找到符合画质上限的可用格式";

pub(crate) fn validate_resolution_floor(value: Option<u16>) -> Result<(), String> {
    if value.is_some_and(|edge| ![360, 480, 720, 1080, 1440, 2160, 4320].contains(&edge)) {
        return Err("请选择一种最低来源分辨率。".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SourceResolution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<[u32; 2]>,
    // None means a format has neither dimension or the source supplied only a summary.
    pub short_edge_upper_bound: Option<u32>,
}

impl SourceResolution {
    pub(crate) fn include(&mut self, width: Option<u32>, height: Option<u32>) {
        let upper_bound = width.into_iter().chain(height).min();
        self.short_edge_upper_bound = self
            .short_edge_upper_bound
            .zip(upper_bound)
            .map(|(previous, current)| previous.max(current));
        if let Some((width, height)) = width.zip(height) {
            let rank = |[width, height]: [u32; 2]| (width.min(height), width.max(height));
            let dimensions = [width, height];
            if self
                .dimensions
                .is_none_or(|current| rank(dimensions) > rank(current))
            {
                self.dimensions = Some(dimensions);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Orientation {
    Landscape,
    Portrait,
    Square,
}

impl Orientation {
    pub(crate) fn from_dimensions(width: Option<u32>, height: Option<u32>) -> Option<Self> {
        let (width, height) = width
            .zip(height)
            .filter(|(width, height)| *width > 0 && *height > 0)?;
        Some(match width.cmp(&height) {
            Ordering::Greater => Self::Landscape,
            Ordering::Less => Self::Portrait,
            Ordering::Equal => Self::Square,
        })
    }

    pub(crate) fn from_formats(formats: &[Format]) -> Option<Self> {
        formats
            .iter()
            .filter(|format| format.video_codec.as_deref() != Some("none"))
            .find_map(|format| Self::from_dimensions(format.width, format.height))
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Landscape => "横屏",
            Self::Portrait => "竖屏",
            Self::Square => "方形",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum DynamicRange {
    Sdr,
    Hdr,
    Hdr10,
    Hdr10Plus,
    Hlg,
    DolbyVision,
}

impl DynamicRange {
    fn filter(self) -> &'static str {
        match self {
            Self::Sdr => "[dynamic_range=SDR]",
            Self::Hdr => "[dynamic_range~='^(?:HDR10\\+?|HDR12|HLG|DV)$']",
            Self::Hdr10 => "[dynamic_range=HDR10]",
            Self::Hdr10Plus => "[dynamic_range='HDR10+']",
            Self::Hlg => "[dynamic_range=HLG]",
            Self::DolbyVision => "[dynamic_range=DV]",
        }
    }

    fn matches(self, value: Option<&str>) -> bool {
        match self {
            Self::Sdr => value == Some("SDR"),
            Self::Hdr => matches!(value, Some("HDR10" | "HDR10+" | "HDR12" | "HLG" | "DV")),
            Self::Hdr10 => value == Some("HDR10"),
            Self::Hdr10Plus => value == Some("HDR10+"),
            Self::Hlg => value == Some("HLG"),
            Self::DolbyVision => value == Some("DV"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preference {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<DynamicRange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_fps: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
}

impl Preference {
    pub(crate) fn is_empty(&self) -> bool {
        self.dynamic_range.is_none() && self.min_fps.is_none() && self.max_fps.is_none()
    }

    pub(crate) fn wants_hdr(self) -> bool {
        self.dynamic_range
            .is_some_and(|range| !matches!(range, DynamicRange::Sdr))
    }

    pub(crate) fn validate(self) -> Result<(), String> {
        if [self.min_fps, self.max_fps]
            .into_iter()
            .flatten()
            .any(|rate| !(1.0..=1000.0).contains(&rate))
            || self
                .min_fps
                .zip(self.max_fps)
                .is_some_and(|(min, max)| min > max)
        {
            return Err("帧率须在 1 到 1000 fps 之间，下限须小于或等于上限".into());
        }
        Ok(())
    }

    pub(crate) fn filter(self) -> String {
        let mut filter = self
            .dynamic_range
            .map_or_else(String::new, |range| range.filter().into());
        if let Some(fps) = self.min_fps {
            filter.push_str(&format!("[fps>={fps}]"));
        }
        if let Some(fps) = self.max_fps {
            filter.push_str(&format!("[fps<={fps}]"));
        }
        filter
    }

    pub(crate) fn matches(self, dynamic_range: Option<&str>, fps: Option<f64>) -> bool {
        self.dynamic_range
            .is_none_or(|range| range.matches(dynamic_range))
            && self
                .min_fps
                .is_none_or(|min| fps.is_some_and(|fps| fps >= min))
            && self
                .max_fps
                .is_none_or(|max| fps.is_some_and(|fps| fps <= max))
    }
}

pub(crate) fn dynamic_range(value: &str) -> Option<&'static str> {
    match value {
        "SDR" => Some("SDR"),
        "HDR10" => Some("HDR10"),
        "HDR10+" => Some("HDR10+"),
        "HDR12" => Some("HDR12"),
        "HLG" => Some("HLG"),
        "DV" => Some("Dolby Vision"),
        _ => None,
    }
}
