pub const ORIGINAL: &str = "original";
pub const ORIGINAL_REPORT_PREFIX: &str = "QD_SOURCE_SUBS ";
pub const ORIGINAL_REPORT_TEMPLATE: &str =
    "before_dl:QD_SOURCE_SUBS %(requested_subtitles.:.filepath)j";
pub const MAX_SOURCE_FORMATS: usize = 6;

pub fn source_extension(value: &str) -> Option<String> {
    let value = value.trim();
    if (1..=12).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        let extension = value.to_ascii_lowercase();
        return (extension != "best").then_some(extension);
    }
    None
}

pub fn normalize_source_formats(formats: &[String]) -> Result<Vec<String>, String> {
    if formats.len() > MAX_SOURCE_FORMATS {
        return Err(format!(
            "最多依次选择 {MAX_SOURCE_FORMATS} 种来源字幕格式。"
        ));
    }
    let mut normalized = Vec::with_capacity(formats.len());
    for value in formats {
        let extension =
            source_extension(value).ok_or("来源字幕格式须为 1 至 12 位英文字母或数字。")?;
        if normalized.contains(&extension) {
            return Err("请移除重复的来源字幕格式。".into());
        }
        normalized.push(extension);
    }
    Ok(normalized)
}

pub fn supported(format: &str) -> bool {
    matches!(format, "srt" | "vtt" | "txt" | "ass" | "lrc" | ORIGINAL)
}

pub fn can_embed(container: &str, format: &str) -> bool {
    matches!(
        (container, format),
        ("mp4" | "mov" | "mkv", "srt" | "vtt") | ("mkv", "ass") | ("webm", "vtt")
    )
}

pub fn download_format(format: &str, clipping: bool) -> &str {
    match (format, clipping) {
        ("txt", _) | ("lrc", true) => "srt",
        (format, _) => format,
    }
}

pub fn transcription_format(format: &str) -> &str {
    match format {
        ORIGINAL | "txt" => "srt",
        format => format,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_preferences_accept_extensions_and_keep_order() {
        let inputs = |values: &[&str]| {
            values
                .iter()
                .map(|value| (*value).into())
                .collect::<Vec<String>>()
        };
        assert_eq!(
            normalize_source_formats(&inputs(&[" ASS ", "vtt", "JSON3"])).unwrap(),
            ["ass", "vtt", "json3"]
        );
        assert_eq!(normalize_source_formats(&[]).unwrap().len(), 0);
        for invalid in [
            vec!["ASS", "ass"],
            vec!["ass/vtt"],
            vec!["best"],
            vec!["."],
            vec!["--exec"],
            vec!["abcdefghijklmn"],
            vec!["a", "b", "c", "d", "e", "f", "g"],
        ] {
            assert!(
                normalize_source_formats(&inputs(&invalid)).is_err(),
                "{invalid:?}"
            );
        }
    }
}
