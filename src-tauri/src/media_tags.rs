use crate::{advanced::Target, model::MediaItem};
use serde::{Deserialize, Serialize};

const MAX_TEXT: usize = 160;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct MediaTags {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
}

impl MediaTags {
    pub(crate) fn fields(&self) -> [(&'static str, &'static str, Option<&str>); 7] {
        [
            ("title", "标题", self.title.as_deref()),
            ("artist", "作者", self.artist.as_deref()),
            ("album", "专辑", self.album.as_deref()),
            ("album_artist", "专辑作者", self.album_artist.as_deref()),
            ("genre", "流派", self.genre.as_deref()),
            ("date", "年份", self.date.as_deref()),
            ("track", "曲目编号", self.track.as_deref()),
        ]
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.fields().iter().all(|(_, _, value)| value.is_none())
    }

    pub(crate) fn supports_collection(target: Target<'_>) -> bool {
        match target {
            Target::Video { container, .. } => matches!(container, "mp4" | "mkv" | "webm"),
            Target::Audio { format, .. } => matches!(
                format,
                "mp3" | "m4a" | "aac" | "opus" | "vorbis" | "flac" | "alac" | "aiff" | "wav"
            ),
            Target::Sidecars => false,
        }
    }

    pub(crate) fn resolve(
        configured: Option<&Self>,
        by_collection: bool,
        item: &MediaItem,
    ) -> Option<Self> {
        let mut tags = configured.cloned().unwrap_or_default();
        for tag in [
            &mut tags.title,
            &mut tags.artist,
            &mut tags.album,
            &mut tags.album_artist,
            &mut tags.genre,
            &mut tags.date,
            &mut tags.track,
        ] {
            *tag = tag
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned);
        }
        if let Some(index) = tags.track.as_deref().and_then(track_number) {
            tags.track = Some(index.to_string());
        }
        if let Some(album) = item.playlist_title.as_deref().filter(|_| by_collection) {
            let title: String = album
                .trim()
                .chars()
                .take(MAX_TEXT)
                .map(|ch| {
                    if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
                        ' '
                    } else {
                        ch
                    }
                })
                .collect();
            let title = title.trim();
            if !title.is_empty() {
                if tags.album.is_none() {
                    tags.album = Some(title.to_owned());
                }
                if tags.track.is_none() {
                    tags.track = [item.source_index, item.playlist_index]
                        .into_iter()
                        .flatten()
                        .find(|index| (1..=u16::MAX as u32).contains(index))
                        .map(|index| index.to_string());
                }
            }
        }
        (!tags.is_empty()).then_some(tags)
    }

    pub(crate) fn validate(&self, target: Target<'_>, embed_metadata: bool) -> Result<(), String> {
        self.validate_fields(|key| {
            embed_metadata
                && Self::supports_collection(target)
                && !(key == "album_artist" && matches!(target, Target::Audio { format: "wav", .. }))
        })
    }

    pub(crate) fn validate_edits(&self, accepts_album_artist: bool) -> Result<(), String> {
        if self.is_empty() {
            return Err("请至少修改一项标签。".into());
        }
        if !accepts_album_artist && self.album_artist.is_some() {
            return Err("WAV 标签不支持专辑作者。".into());
        }
        self.validate_fields(|_| true)
    }

    fn validate_fields(&self, supported: impl Fn(&str) -> bool) -> Result<(), String> {
        for (key, label, raw) in self.fields() {
            let Some(raw) = raw else { continue };
            if raw
                .chars()
                .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
            {
                return Err(format!("{label}须为单行文字。"));
            }
            let value = raw.trim();
            if value.is_empty() {
                continue;
            }
            if !supported(key) {
                return Err(format!(
                    "填写{label}需要启用元数据写入并使用支持该标签的导出格式。"
                ));
            }
            if key == "date" {
                if value.len() != 4 || value == "0000" || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return Err("年份须为 0001 到 9999 之间的四位数字。".into());
                }
            } else if key == "track" {
                if track_number(value).is_none() {
                    return Err("曲目编号须为 1 到 65535 之间的整数。".into());
                }
            } else if value.chars().count() > MAX_TEXT {
                return Err(format!("{label}最多可填 {MAX_TEXT} 个字符。"));
            }
        }
        Ok(())
    }

    pub(crate) fn arguments(&self) -> impl Iterator<Item = String> + '_ {
        self.fields().into_iter().filter_map(|(key, _, raw)| {
            let value = raw?.trim();
            if value.is_empty() {
                return None;
            }
            // Wrap the literal so the parser cannot read it as a field or consume a trailing
            // backslash as a separator escape. Only the fixed meta_* field is assigned.
            let escaped = value.replace('%', "%%").replace(':', "\\:");
            Some(format!(
                "--parse-metadata=post_process:0{escaped}1:0%(meta_{key})s1"
            ))
        })
    }
}

pub(crate) fn track_number(value: &str) -> Option<u16> {
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|index| *index != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_named_fields_and_supported_values() {
        let mut tags = MediaTags {
            title: Some(r"  第 1 讲: 100% %(id)s \名称\  ".into()),
            ..Default::default()
        };
        let audio = Target::Audio {
            format: "wav",
            clipping: false,
        };
        assert!(tags.validate(audio, true).is_ok());
        assert!(tags.validate(audio, false).is_err());
        assert!(tags.validate(Target::Sidecars, true).is_err());
        assert_eq!(
            tags.arguments().collect::<Vec<_>>(),
            [r"--parse-metadata=post_process:0第 1 讲\: 100%% %%(id)s \名称\1:0%(meta_title)s1"]
        );
        tags.album_artist = Some("工作室".into());
        assert!(tags.validate(audio, true).is_err());
        let m4a = Target::Audio {
            format: "m4a",
            clipping: false,
        };
        assert!(tags.validate(m4a, true).is_ok());
        tags.date = Some("0000".into());
        assert!(tags.validate(m4a, true).is_err());
        tags.date = Some("2024".into());
        tags.genre = Some("跨\n行".into());
        assert!(tags.validate(m4a, true).is_err());
        tags.genre = None;
        for invalid in ["0", "65536", "+12", "5/20", "5.5"] {
            tags.track = Some(invalid.into());
            assert!(tags.validate(m4a, true).is_err());
        }
        tags.track = Some("65535".into());
        assert!(tags.validate(m4a, true).is_ok());
        assert!(serde_json::from_value::<MediaTags>(serde_json::json!({"meta_url": "x"})).is_err());
    }
}
