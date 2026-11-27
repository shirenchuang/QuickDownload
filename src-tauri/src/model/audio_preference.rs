use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const LANGUAGE_CODES: &str = include_str!("audio_language_codes.txt");
const MAX_LANGUAGES: usize = 6;
pub(crate) const UNAVAILABLE: &str = "未找到符合音轨语言偏好的可用格式";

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
}

impl AudioPreference {
    pub fn is_empty(&self) -> bool {
        self.languages.is_empty()
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.languages.len() > MAX_LANGUAGES {
            return Err(format!("最多可以设置 {MAX_LANGUAGES} 种音轨语言"));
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
        }
    }

    pub(crate) fn select(&self, default: &str, for_audio: impl Fn(&str) -> String) -> String {
        let mut choices: Vec<_> = self
            .normalized()
            .languages
            .iter()
            .map(|code| for_audio(&language_filter(code)))
            .collect();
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
}
