use crate::clips::{
    caption_timing, milliseconds, stamp, subtitle_blocks, AssEventFields, ClipRange,
};
use regex::{Captures, Regex};
use serde::Serialize;
use std::sync::LazyLock;

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cue {
    start_millis: u64,
    end_millis: Option<u64>,
    text: String,
}

pub(super) fn cues(source: &str, extension: &str, truncated: bool) -> Vec<Cue> {
    let source = source.replace("\r\n", "\n").replace('\r', "\n");
    match extension {
        "srt" | "vtt" => srt_cues(&source, truncated),
        "ass" | "ssa" => ass_cues(complete_lines(&source, truncated)),
        "lrc" => lrc_cues(complete_lines(&source, truncated)),
        _ => Vec::new(),
    }
}

pub(crate) fn timed_text_as_srt(source: &str, extension: &str) -> Option<String> {
    use std::fmt::Write;
    let mut srt = String::new();
    for (index, cue) in cues(source, extension, false).into_iter().enumerate() {
        let end = cue.end_millis?;
        // Keep paragraph breaks inside a cue from becoming SRT block delimiters.
        let text = cue
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let _ = writeln!(
            srt,
            "{}\n{} --> {}\n{}\n",
            index + 1,
            stamp(cue.start_millis, ','),
            stamp(end, ','),
            text
        );
    }
    (!srt.is_empty()).then_some(srt)
}

fn complete_lines(source: &str, truncated: bool) -> &str {
    if truncated {
        source.rsplit_once('\n').map_or("", |(body, _)| body)
    } else {
        source
    }
}

fn srt_cues(source: &str, truncated: bool) -> Vec<Cue> {
    let mut output = Vec::new();
    let mut blocks = subtitle_blocks(source).peekable();
    while let Some(block) = blocks.next() {
        if truncated && blocks.peek().is_none() {
            break;
        }
        let mut lines = block.lines();
        let Some(first) = lines.next() else { continue };
        let first = first.trim_start_matches('\u{feff}').trim();
        if matches!(first, "NOTE" | "STYLE" | "REGION")
            || first
                .strip_prefix("NOTE")
                .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        {
            continue;
        }
        if let Some((start, end, _)) =
            caption_timing(first).or_else(|| lines.next().and_then(caption_timing))
        {
            append(
                &mut output,
                start,
                Some(end),
                lines.collect::<Vec<_>>().join("\n"),
            );
        }
    }
    output
}

fn ass_cues(source: &str) -> Vec<Cue> {
    static OVERRIDE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\\[^{}]*\}").unwrap());
    let mut output = Vec::new();
    let mut events = false;
    let mut layout = None;
    for line in source.lines().map(str::trim) {
        if line.starts_with('[') && line.ends_with(']') {
            events = line.eq_ignore_ascii_case("[Events]");
            layout = events.then_some(AssEventFields::DEFAULT);
        }
        let Some((kind, values)) = line.split_once(':').filter(|_| events) else {
            continue;
        };
        if kind.eq_ignore_ascii_case("Format") {
            layout = AssEventFields::parse(values);
        } else if kind.eq_ignore_ascii_case("Dialogue") {
            let Some(layout) = layout else { continue };
            let Some(values) = layout.values(values.trim_start()) else {
                continue;
            };
            if let (Some(start), Some(end)) = (
                milliseconds(values[layout.start].trim()),
                milliseconds(values[layout.end].trim()),
            ) {
                let text = OVERRIDE
                    .replace_all(values[layout.text], "")
                    .replace("\\N", "\n")
                    .replace("\\n", "\n")
                    .replace("\\h", " ");
                append(&mut output, start, Some(end), text);
            }
        }
    }
    output
}

fn lrc_cues(source: &str) -> Vec<Cue> {
    let mut output = Vec::new();
    let mut remaining_bytes = source.len().saturating_mul(2);
    for mut line in source.trim_start_matches('\u{feff}').lines().map(str::trim) {
        let mut times = Vec::new();
        while let Some((time, rest)) = line.strip_prefix('[').and_then(|tag| tag.split_once(']')) {
            let time = milliseconds(time).or_else(|| milliseconds(&format!("{time}.0")));
            let Some(time) = time else { break };
            times.push(time);
            line = rest;
        }
        // Clean the line once even when it repeats at multiple timestamps.
        if times.is_empty() {
            continue;
        }
        let text = plain(line);
        let rendered_bytes = text.len().saturating_mul(times.len());
        if rendered_bytes > remaining_bytes {
            return Vec::new();
        }
        remaining_bytes -= rendered_bytes;
        for time in times {
            if time <= crate::model::MAX_SAFE_JSON_INTEGER {
                output.push(Cue {
                    start_millis: time,
                    end_millis: None,
                    text: text.clone(),
                });
            }
        }
    }
    output.sort_by_key(|cue| cue.start_millis);
    let mut latest = None;
    let mut following = None;
    for cue in output.iter_mut().rev() {
        if latest != Some(cue.start_millis) {
            following = latest;
            latest = Some(cue.start_millis);
        }
        cue.end_millis = following;
    }
    output.retain(|cue| !cue.text.is_empty());
    output
}

pub(crate) fn retime_lyrics_as_srt(source: &str, range: ClipRange) -> Option<String> {
    use std::fmt::Write;
    let start = (range.start * 1000.0).round() as u64;
    let end = (range.end * 1000.0).round() as u64;
    let mut result = String::new();
    let mut index = 0;
    for cue in lrc_cues(source) {
        let from = cue.start_millis.max(start);
        let to = cue.end_millis.unwrap_or(end).min(end);
        if from >= to {
            continue;
        }
        index += 1;
        let _ = writeln!(
            result,
            "{index}\n{} --> {}\n{}\n",
            stamp(from - start, ','),
            stamp(to - start, ','),
            cue.text
        );
    }
    (index > 0).then_some(result)
}

fn append(output: &mut Vec<Cue>, start: u64, end: Option<u64>, text: String) {
    append_clean(output, start, end, plain(&text));
}

fn append_clean(output: &mut Vec<Cue>, start: u64, end: Option<u64>, text: String) {
    const MAX_SAFE_MILLIS: u64 = 9_007_199_254_740_991;
    if !text.is_empty()
        && start <= MAX_SAFE_MILLIS
        && end.is_none_or(|end| start < end && end <= MAX_SAFE_MILLIS)
    {
        output.push(Cue {
            start_millis: start,
            end_millis: end,
            text,
        });
    }
}

fn plain(text: &str) -> String {
    static TAGS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"(?i)</?(?:b|i|u|s|font|ruby|rt|lang|v|c(?:\.[\w-]+)*)(?:[ \t]+[^<>\n]*)?>|<br\s*/?>|<\d+:\d+(?::\d+)?\.\d+>"
    ).unwrap()
    });
    static ENTITIES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"&(?:amp|lt|gt|quot|apos|nbsp|lrm|rlm|#\d{1,7}|#[xX][0-9a-fA-F]{1,6});")
            .unwrap()
    });
    let text = TAGS.replace_all(text, |capture: &Captures<'_>| {
        if capture[0]
            .as_bytes()
            .get(1..3)
            .is_some_and(|name| name.eq_ignore_ascii_case(b"br"))
        {
            "\n"
        } else {
            ""
        }
    });
    ENTITIES
        .replace_all(&text, |capture: &Captures<'_>| {
            let token = &capture[0][1..capture[0].len() - 1];
            match token {
                "amp" => "&".to_owned(),
                "lt" => "<".to_owned(),
                "gt" => ">".to_owned(),
                "quot" => "\"".to_owned(),
                "apos" => "'".to_owned(),
                "nbsp" => " ".to_owned(),
                "lrm" => "\u{200e}".to_owned(),
                "rlm" => "\u{200f}".to_owned(),
                numeric => {
                    let numeric = numeric.trim_start_matches('#');
                    let code = match numeric.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => numeric.parse(),
                    };
                    code.ok()
                        .and_then(char::from_u32)
                        .filter(|character| !character.is_control())
                        .map_or_else(|| capture[0].to_owned(), String::from)
                }
            }
        })
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_readable_cues_from_generated_and_platform_subtitles() {
        let vtt = "WEBVTT\r\n\r\nNOTE chapters\r\n1:00.000 --> 1:01.000\r\nIgnore\r\n\r\nchapter-a\r\n01:01.234 --> 01:03.010 align:start\r\n<v Reader><c.color>第一次</c> &amp; 第二次 <00:01:02.000><i>字幕</i>";
        assert_eq!(
            cues(vtt, "vtt", false),
            [Cue {
                start_millis: 61_234,
                end_millis: Some(63_010),
                text: "第一次 & 第二次 字幕".into(),
            }]
        );
        let ass = "[Events]\nFormat: Text, End, Start, Style\nDialogue: {\\b1}标题, 正文\\N第二行,0:00:05.00,0:00:01.30,Default";
        assert_eq!(
            cues(ass, "ass", false),
            [Cue {
                start_millis: 1300,
                end_millis: Some(5000),
                text: "标题, 正文\n第二行".into(),
            }]
        );
        let lrc = "[ti:测试]\n[00:01.20][0:25]同一句";
        assert_eq!(
            cues(lrc, "lrc", false)
                .iter()
                .map(|cue| cue.start_millis)
                .collect::<Vec<_>>(),
            [1200, 25000]
        );
        let srt =
            "1\n00:00:01,500 --> 00:00:02,000\n第一句\n\n2\n00:00:03,000 --> 00:00:05,000\n截断";
        assert_eq!(cues(srt, "srt", true)[0].text, "第一句");
        assert_eq!(cues(srt, "srt", true).len(), 1);
        assert_eq!(cues(srt, "srt", false).len(), 2);
    }
}
