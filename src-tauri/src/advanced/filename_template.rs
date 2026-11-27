use serde::{Deserialize, Serialize};

pub(super) const BASENAME: &str = "__qd_filename";
pub(super) const SOURCE_INDEX: &str = "__qd_source_index";
pub(super) const INDEX_FIELD: &str = "%(playlist_index,__qd_source_index|单条)05d";
pub(super) const SOURCE_FIELD: &str = "__qd_filename_source";
pub(super) const PLAYLIST_FIELD: &str = "__qd_filename_playlist";
const DEVICE_NAME: &str =
    r"(?i)^(?=(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[1-9¹²³]|LPT[1-9¹²³]) *(?:\.|$))";
const MAX_REPLACEMENTS: usize = 8;
const TEXT_LIMIT: usize = 120;
const LIMIT_WORKING_NAME: &str = r"(?s)\A(.{4096}).+";

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Position {
    #[default]
    Anywhere,
    Prefix,
    Suffix,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FilenameReplacement {
    find: String,
    replacement: String,
    #[serde(default)]
    position: Position,
}

pub(super) fn validate_replacements(rules: &[FilenameReplacement]) -> Result<(), String> {
    if rules.len() > MAX_REPLACEMENTS {
        return Err(format!("最多可设置 {MAX_REPLACEMENTS} 条文件名清理规则。"));
    }
    for (index, rule) in rules.iter().enumerate() {
        if rule.find.is_empty() {
            return Err(format!("第 {} 条规则需要填写查找文字。", index + 1));
        }
        if [&rule.find, &rule.replacement]
            .iter()
            .any(|text| text.chars().count() > TEXT_LIMIT || text.chars().any(char::is_control))
        {
            return Err(format!(
                "第 {} 条规则的查找和替换文字各须为 {TEXT_LIMIT} 字符以内的单行文字。",
                index + 1
            ));
        }
    }
    Ok(())
}

pub(super) fn compile(value: Option<&str>) -> Result<String, String> {
    let original = value.unwrap_or_default().trim();
    if original.chars().count() > 240
        || original.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
    {
        return Err(
            "文件名模板须为 240 字符以内的单行名称，不能包含目录分隔符或文件名保留字符".into(),
        );
    }
    let mut remaining = original
        .strip_suffix(".{ext}")
        .unwrap_or(original)
        .trim_end();
    if matches!(remaining, "" | "." | "..") {
        return Err("请填写文件名模板".into());
    }
    let mut expression = String::new();
    while !remaining.is_empty() {
        if let Some(rest) = remaining.strip_prefix("{{") {
            expression.push('{');
            remaining = rest;
        } else if let Some(rest) = remaining.strip_prefix("}}") {
            expression.push('}');
            remaining = rest;
        } else if let Some(rest) = remaining.strip_prefix('{') {
            let (field, rest) = rest.split_once('}').ok_or("文件名字段需要成对的花括号")?;
            expression.push_str(match field {
                "title" => "%(title,id|素材)s",
                "author" => "%(creator,uploader,channel|未知作者)s",
                "id" => "%(id|素材)s",
                "date" => "%(upload_date>%Y-%m-%d,release_date>%Y-%m-%d|未知日期)s",
                "index" => INDEX_FIELD,
                "site" => "%(__qd_filename_source,extractor_key|未知来源)s",
                "playlist" => "%(__qd_filename_playlist,playlist_title,playlist|单条)s",
                "resolution" => "%(resolution,height&{}p|未知分辨率)s",
                "format" => "%(format_id|未知轨道)s",
                _ => return Err(format!("文件名模板含有未知字段 {{{field}}}")),
            });
            remaining = rest;
        } else if remaining.starts_with('}') {
            return Err("文件名字段需要成对的花括号".into());
        } else {
            let end = remaining.find(['{', '}']).unwrap_or(remaining.len());
            expression.push_str(&remaining[..end].replace('%', "%%"));
            remaining = &remaining[end..];
        }
    }
    Ok(expression)
}

pub(super) fn literal_metadata(field: &str, value: &str) -> String {
    // Metadata inputs are themselves output templates and use a colon separator.
    let literal = value
        .chars()
        .filter(|character| !character.is_control())
        .take(300)
        .collect::<String>()
        .replace(':', "_")
        .replace('%', "%%");
    format!("--parse-metadata=video:{literal}%(__qd_literal_end|)s:%({field})s")
}

pub(super) fn arguments(
    value: Option<&str>,
    rules: &[FilenameReplacement],
) -> Result<Vec<String>, String> {
    basename_arguments(&compile(value)?, rules)
}

pub(super) fn basename_arguments(
    expression: &str,
    rules: &[FilenameReplacement],
) -> Result<Vec<String>, String> {
    validate_replacements(rules)?;
    let field = format!("video:{BASENAME}");
    let mut args = vec![
        "--parse-metadata".into(),
        format!("video:{expression}:%({BASENAME})s"),
    ];
    let mut replace = |pattern: String, replacement: String| {
        args.extend([
            "--replace-in-metadata".into(),
            field.clone(),
            pattern,
            replacement,
        ]);
    };
    for rule in rules {
        let literal = regex::escape(&rule.find);
        let pattern = match rule.position {
            Position::Anywhere => literal,
            Position::Prefix => format!(r"\A{literal}"),
            Position::Suffix => format!(r"{literal}\Z"),
        };
        // Bound repeated expansions from a rule that replaces every occurrence.
        if matches!(rule.position, Position::Anywhere)
            && rule.replacement.chars().count() > rule.find.chars().count()
        {
            replace(LIMIT_WORKING_NAME.into(), r"\1".into());
        }
        replace(pattern, rule.replacement.replace('\\', "\\\\"));
    }
    // Keep original metadata intact and sanitize the rendered stem before truncating it.
    for (pattern, replacement) in [
        (r#"[<>:"/\\|?*\x00-\x1f\x7f-\x9f]"#, "_"),
        (r"^[\s.]+", "_"),
        (r"[\s.]+$", ""),
        (DEVICE_NAME, "_"),
    ] {
        replace(pattern.into(), replacement.into());
    }
    if !rules.is_empty() {
        replace(r"\A\Z".into(), "素材".into());
    }
    Ok(args)
}

#[cfg(test)]
mod tests;
