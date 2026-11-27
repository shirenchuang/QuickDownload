use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) const YOUTUBE_SITE: &str = "youtube.com";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum YoutubeMetadataLanguage {
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
    #[serde(rename = "zh-TW")]
    TraditionalChinese,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "es")]
    Spanish,
}

impl YoutubeMetadataLanguage {
    fn code(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "zh-CN",
            Self::TraditionalChinese => "zh-TW",
            Self::English => "en",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Spanish => "es",
        }
    }
}

type Parameters<'a> = BTreeMap<String, Option<&'a str>>;
type Extractors<'a> = BTreeMap<String, Parameters<'a>>;

fn key(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn parse(text: &str) -> Result<Extractors<'_>, String> {
    if text.len() > 8192 {
        return Err("每个网站的解析参数最多 8 KiB。".into());
    }
    let mut extractors = BTreeMap::new();
    for (offset, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if extractors.len() == 16 {
            return Err("每个网站最多可设置 16 个提取器。".into());
        }
        let error = |detail: &str| format!("站点解析参数第 {} 行。{detail}", offset + 1);
        if line.chars().any(char::is_control) {
            return Err(error("请去除该行的控制字符。"));
        }
        let (extractor, arguments) = line
            .split_once(':')
            .filter(|(extractor, _)| key(extractor.trim()))
            .ok_or_else(|| error("请输入「提取器:参数=值」，例如 youtube:lang=zh-CN。"))?;
        let mut parameters = BTreeMap::new();
        for argument in arguments.split(';') {
            let (name, value) = argument
                .split_once('=')
                .map_or((argument, None), |(name, value)| (name, Some(value.trim())));
            let name = name.trim();
            if !key(name) {
                return Err(error(
                    "提取器参数名无效。可以用分号分隔同一提取器的多个参数。",
                ));
            }
            if parameters
                .insert(name.to_ascii_lowercase().replace('-', "_"), value)
                .is_some()
            {
                return Err(error("同一参数只能设置一次。"));
            }
        }
        if extractors
            .insert(extractor.trim().to_ascii_lowercase(), parameters)
            .is_some()
        {
            return Err(error("每个提取器只占一行，多个参数可以写在同一行。"));
        }
    }
    Ok(extractors)
}

pub(crate) fn validate(text: &str) -> Result<(), String> {
    parse(text).map(|_| ())
}

pub(crate) struct Prepared {
    pub args: Vec<String>,
    pub secrets: Vec<String>,
}

pub(crate) fn prepare(
    text: &str,
    language: Option<YoutubeMetadataLanguage>,
) -> Result<Prepared, String> {
    let mut extractors = parse(text)?;
    if let Some(language) = language {
        extractors
            .entry("youtube".into())
            .or_default()
            .entry("lang".into())
            .or_insert(Some(language.code()));
    }
    let mut args = Vec::with_capacity(extractors.len());
    let mut secrets = Vec::new();
    for (extractor, parameters) in extractors {
        let mut values = Vec::with_capacity(parameters.len());
        for (name, value) in parameters {
            if let Some(value) = value {
                if [
                    "token",
                    "pass",
                    "cookie",
                    "secret",
                    "auth",
                    "session",
                    "visitor_data",
                    "proxy",
                    "credential",
                    "signature",
                    "hls_key",
                    "query",
                ]
                .iter()
                .any(|part| name.contains(part))
                {
                    collect_secrets(value, &mut secrets);
                }
                values.push(format!("{name}={value}"));
            } else {
                values.push(name);
            }
        }
        args.push(format!("{extractor}:{}", values.join(";")));
    }
    secrets.sort_by_key(|value| std::cmp::Reverse(value.len()));
    secrets.dedup();
    Ok(Prepared { args, secrets })
}

fn collect_secrets(value: &str, secrets: &mut Vec<String>) {
    let separators = value
        .match_indices(',')
        .filter_map(|(index, _)| (!value[..index].ends_with('\\')).then_some(index));
    let mut start = 0;
    for end in separators.chain(std::iter::once(value.len())) {
        let field = value[start..end].trim();
        if !field.is_empty() {
            let token = field
                .split_once(['+', '='])
                .map(|(_, token)| token)
                .filter(|token| !token.is_empty());
            for secret in std::iter::once(field).chain(token) {
                secrets.push(secret.to_owned());
                if secret.contains(r"\,") {
                    secrets.push(secret.replace(r"\,", ","));
                }
            }
        }
        start = end + 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_language_choices_with_native_arguments_and_keeps_explicit_overrides() {
        let value = prepare(
            "YouTube:skip=translated_subs\r\n# 局部设置\r\nGeneric:key-query=a=b\\,c",
            Some(YoutubeMetadataLanguage::SimplifiedChinese),
        )
        .unwrap();
        assert_eq!(
            value.args,
            [
                "generic:key_query=a=b\\,c",
                "youtube:lang=zh-CN;skip=translated_subs"
            ]
        );
        let value = prepare(
            "Youtube:Lang=ja;player-client=web,mweb",
            Some(YoutubeMetadataLanguage::TraditionalChinese),
        )
        .unwrap();
        assert_eq!(value.args, ["youtube:lang=ja;player_client=web,mweb"]);
    }

    #[test]
    fn invalid_or_ambiguous_settings_are_reported_without_echoing_values() {
        for text in [
            "--exec PRIVATE_VALUE",
            "youtube:skip=dash;skip=hls",
            "Youtube:lang=en\nyoutube:lang=ja",
            "generic:;",
            "youtube:arg=PRIVATE_VALUE\0",
        ] {
            let error = validate(text).unwrap_err();
            assert!(error.contains("第 "));
            assert!(!error.contains("PRIVATE_VALUE"));
        }
        assert!(validate(&"x".repeat(8193)).is_err());
    }
}
