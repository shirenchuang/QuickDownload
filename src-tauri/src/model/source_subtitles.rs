use super::{audio_preference::canonical_code, subtitle_preference::track_language};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub kind: Kind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Any,
    Manual,
    Automatic,
    None,
}

impl Rule {
    pub(crate) fn normalized(&self) -> Self {
        Self {
            kind: self.kind,
            language: self.language.as_deref().and_then(canonical_code),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self
            .language
            .as_deref()
            .is_some_and(|code| canonical_code(code).is_none())
        {
            return Err("字幕筛选需要有效的语言代码，例如 zh、en-US 或 ja。".into());
        }
        Ok(())
    }

    pub(crate) fn matches(&self, document: &Value) -> bool {
        let language = self.language.as_deref().and_then(canonical_code);
        let has_captions = |key: &str| {
            document[key].as_object().is_some_and(|tracks| {
                tracks.iter().any(|(id, formats)| {
                    !matches!(id.as_str(), "live_chat" | "danmaku")
                        && formats
                            .as_array()
                            .is_some_and(|formats| !formats.is_empty())
                        && language.as_ref().is_none_or(|language| {
                            track_language(id).is_some_and(|code| {
                                code == *language
                                    || code
                                        .strip_prefix(language)
                                        .is_some_and(|suffix| suffix.starts_with('-'))
                            })
                        })
                })
            })
        };
        match self.kind {
            Kind::Manual => has_captions("subtitles"),
            Kind::Automatic => has_captions("automatic_captions"),
            Kind::Any => has_captions("subtitles") || has_captions("automatic_captions"),
            Kind::None => !has_captions("subtitles") && !has_captions("automatic_captions"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn source_subtitles_distinguish_types_and_language_variants() {
        let document = json!({
            "subtitles": { "zho_TW": [{ "ext": "srt" }], "ja": [], "danmaku": [{ "ext": "xml" }] },
            "automatic_captions": { "zho_TW": [{ "ext": "vtt" }], "ai-en": [{ "ext": "vtt" }] }
        });
        let rule = |kind, code: &str| Rule {
            kind,
            language: Some(code.into()),
        };
        assert!(rule(Kind::Manual, "zh").matches(&document));
        assert!(rule(Kind::Automatic, "ZHO_tw").matches(&document));
        assert!(rule(Kind::Automatic, "eng").matches(&document));
        assert!(rule(Kind::None, "ja").matches(&document));
        assert!(!rule(Kind::Any, "zh-CN").matches(&document));
        assert!(rule(Kind::Any, "[zh]").validate().is_err());
        assert!(Rule {
            kind: Kind::None,
            language: None
        }
        .matches(&json!({
            "subtitles": { "danmaku": [{ "ext": "xml" }] },
            "automatic_captions": { "live_chat": [{ "ext": "json" }] }
        })));
    }
}
