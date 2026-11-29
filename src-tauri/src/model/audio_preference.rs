use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const LANGUAGE_CODES: &str = include_str!("audio_language_codes.txt");
const MAX_LANGUAGES: usize = 6;
pub(crate) const UNAVAILABLE: &str = "未找到符合音轨偏好的可用格式";

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fallback {
    #[default]
    Automatic,
    Required,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioPreference {
    pub languages: Vec<String>,
    pub fallback: Fallback,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
}

impl AudioPreference {
    pub fn is_empty(&self) -> bool {
        self.languages.is_empty() && self.channels.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.languages.len() > MAX_LANGUAGES {
            return Err(format!("最多可以设置 {MAX_LANGUAGES} 种音轨语言"));
        }
        if self.channels == Some(0) {
            return Err("声道数必须大于 0".into());
        }
        if self
            .languages
            .iter()
            .any(|code| canonical_code(code).is_none())
        {
            return Err("音轨语言请填写有效的代码，例如 zh、en-US 或 jpn".into());
        }
        Ok(())
    }

    pub fn normalized(&self) -> Self {
        let mut seen = HashSet::new();
        let languages = self
            .languages
            .iter()
            .filter_map(|value| canonical_code(value))
            .filter(|value| seen.insert(value.clone()))
            .collect();
        Self {
            languages,
            fallback: self.fallback,
            channels: self.channels,
        }
    }

    pub(crate) fn select(&self, default: &str, for_audio: impl Fn(&str) -> String) -> String {
        let preference = self.normalized();
        let channels = preference
            .channels
            .map(|count| format!("[audio_channels={count}]"))
            .unwrap_or_default();
        let mut choices: Vec<_> = preference
            .languages
            .iter()
            .map(|code| for_audio(&(language_filter(code) + &channels)))
            .collect();
        if choices.is_empty() && !channels.is_empty() {
            choices.push(for_audio(&channels));
        }
        if choices.is_empty() || self.fallback == Fallback::Automatic {
            choices.push(default.to_owned());
        }
        choices.join("/")
    }
}

fn aliases(primary: &str) -> Option<&'static str> {
    LANGUAGE_CODES
        .lines()
        .filter(|line| !line.starts_with('#'))
        .find(|line| line.split_whitespace().any(|code| code == primary))
}

pub(crate) fn canonical_code(value: &str) -> Option<String> {
    let normalized = value.trim().replace('_', "-").to_ascii_lowercase();
    if normalized.len() > 35 {
        return None;
    }
    let mut parts = normalized.split('-');
    let primary = parts.next()?;
    if !(2..=3).contains(&primary.len())
        || !primary.bytes().all(|ch| ch.is_ascii_lowercase())
        || !parts.all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|ch| ch.is_ascii_alphanumeric())
        })
    {
        return None;
    }
    let standard = aliases(primary)
        .and_then(|row| row.split_whitespace().next())
        .unwrap_or(primary);
    Some(format!("{standard}{}", &normalized[primary.len()..]))
}

fn language_filter(code: &str) -> String {
    let mut parts = code.split('-');
    let primary = parts.next().expect("validated language");
    let alternatives = aliases(primary).map_or_else(
        || primary.to_owned(),
        |row| row.split_whitespace().collect::<Vec<_>>().join("|"),
    );
    let suffix: String = parts.map(|part| format!("[-_]{part}")).collect();
    format!("[language~='(?i)^(?:{alternatives}){suffix}(?:[-_]|$)']")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_canonical_codes_and_validates_selector_tokens() {
        let preference = AudioPreference {
            languages: vec![" FRA_ca ".into(), "fr-CA".into(), "EN".into(), "jpn".into()],
            fallback: Fallback::Required,
            channels: None,
        };
        assert!(preference.validate().is_ok());
        assert_eq!(preference.normalized().languages, ["fr-ca", "en", "ja"]);
        assert_eq!(
            preference.select("ba", |language| format!("ba{language}")),
            "ba[language~='(?i)^(?:fr|fra|fre)[-_]ca(?:[-_]|$)']/ba[language~='(?i)^(?:en|eng)(?:[-_]|$)']/ba[language~='(?i)^(?:ja|jpn)(?:[-_]|$)']"
        );
        for invalid in [
            "",
            "f",
            "en--us",
            "en-us]",
            "en/ba",
            "英语",
            "en-unbounded",
            "-fr",
        ] {
            assert!(canonical_code(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn matches_channel_count_with_or_without_an_ordered_language_preference() {
        let mut preference = AudioPreference {
            channels: Some(6),
            ..Default::default()
        };
        let select = |preference: &AudioPreference| {
            preference.select("bv*+ba/b", |filter| format!("bv+ba{filter}/b{filter}"))
        };
        assert!(!preference.is_empty());
        assert!(preference.validate().is_ok());
        assert_eq!(
            select(&preference),
            "bv+ba[audio_channels=6]/b[audio_channels=6]/bv*+ba/b"
        );
        preference.fallback = Fallback::Required;
        preference.languages = vec!["fr".into(), "en".into()];
        assert_eq!(
            select(&preference),
            concat!(
                "bv+ba[language~='(?i)^(?:fr|fra|fre)(?:[-_]|$)'][audio_channels=6]/",
                "b[language~='(?i)^(?:fr|fra|fre)(?:[-_]|$)'][audio_channels=6]/",
                "bv+ba[language~='(?i)^(?:en|eng)(?:[-_]|$)'][audio_channels=6]/",
                "b[language~='(?i)^(?:en|eng)(?:[-_]|$)'][audio_channels=6]"
            )
        );
        preference.channels = Some(0);
        assert!(preference.validate().is_err());
    }
}
