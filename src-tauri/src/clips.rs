use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub const MAX_RANGES: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinkTime {
    pub start: f64,
    pub end: Option<f64>,
}

impl LinkTime {
    pub fn new(start: Option<f64>, end: Option<f64>) -> Option<Self> {
        let normalized = |value: f64| {
            let millis = (value * 1_000.0).round();
            (value >= 0.0 && millis <= crate::model::MAX_SAFE_JSON_INTEGER as f64)
                .then_some(millis / 1_000.0)
        };
        let start = normalized(start.unwrap_or(0.0))?;
        let end = match end {
            Some(value) => Some(normalized(value).filter(|value| *value > start)?),
            None if start == 0.0 => return None,
            None => None,
        };
        Some(Self { start, end })
    }

    pub fn from_fragment(fragment: &str) -> Option<Self> {
        let mut times =
            url::form_urlencoded::parse(fragment.as_bytes()).filter(|(key, _)| key == "t");
        let (_, value) = times.next()?;
        if times.next().is_some() {
            return None;
        }
        let value = value.strip_prefix("npt:").unwrap_or(&value);
        if let Some((start, end)) = value.split_once(',') {
            let start = if start.is_empty() {
                None
            } else {
                Some(parse_npt(start)?)
            };
            Self::new(start, Some(parse_npt(end)?))
        } else {
            Self::new(Some(parse_npt(value)?), None)
        }
    }
}

fn parse_npt(value: &str) -> Option<f64> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parts: Vec<_> = whole.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let seconds = parts
        .iter()
        .enumerate()
        .try_fold(0_f64, |total, (index, part)| {
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let number = part.parse::<f64>().ok()?;
            if parts.len() > 1
                && (index > 0 || parts.len() == 2)
                && (part.len() != 2 || number > 59.0)
            {
                return None;
            }
            Some(total * 60.0 + number)
        })?;
    let fraction = fraction
        .bytes()
        .take(4)
        .enumerate()
        .fold(0.0, |fraction, (index, digit)| {
            fraction + f64::from(digit - b'0') / 10_f64.powi(index as i32 + 1)
        });
    Some(seconds + fraction)
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipRange {
    pub start: f64,
    pub end: f64,
}

impl ClipRange {
    pub fn valid(self) -> bool {
        self.start.is_finite()
            && self.end.is_finite()
            && self.start >= 0.0
            && self.end > self.start
            && self.argument().len() <= 120
    }

    pub fn argument(self) -> String {
        format!("*{}-{}", self.start + 0.0, self.end)
    }

    fn matches_request(self, requested: Self, source_offset: f64) -> bool {
        let end_delta = requested.end + source_offset - self.end;
        self.valid()
            && (self.start - (requested.start + source_offset)).abs() < 0.000_001
            // yt-dlp may clamp the upper bound when its precise duration is newly available.
            && (-0.000_001..=0.500_001).contains(&end_delta)
    }
}

#[derive(Deserialize)]
pub struct ClipOutput {
    pub path: PathBuf,
    number: usize,
    #[serde(flatten)]
    range: ClipRange,
}

pub const REPORT_TEMPLATE: &str = r#"after_move:QD_CLIP {"path":%(filepath)j,"number":%(autonumber)j,"start":%(section_start)j,"end":%(section_end)j}"#;
const SOURCE_SUBTITLES: &str = ".quickdownload-clip-subs";
const TEMPORARY_DOWNLOADS: &str = ".quickdownload-clip-work";

pub fn numbered_template(template: &str, ascii: bool) -> String {
    let basename = template.strip_suffix(".%(ext)s").unwrap_or(template);
    let label = if ascii { "clip" } else { "片段" };
    format!("{basename}-{label}%(autonumber)03d.%(ext)s")
}

pub fn subtitle_template(template: &str) -> String {
    format!("subtitle:{SOURCE_SUBTITLES}/{template}")
}

pub fn subtitle_temp_directory(staging: &Path) -> PathBuf {
    staging.join(TEMPORARY_DOWNLOADS)
}

pub fn validate_outputs(
    staging: &Path,
    ranges: &[ClipRange],
    outputs: &[ClipOutput],
) -> Result<Vec<PathBuf>, String> {
    if ranges.is_empty() || outputs.len() < ranges.len() {
        return Err("部分片段未生成。请检查起止时间、来源时长或站点限制".into());
    }
    let paths = crate::original_media::files_in(
        staging,
        outputs.iter().map(|output| output.path.clone()).collect(),
    )
    .map_err(|error| format!("无法读取下载片段。{error}"))?;
    let mut order = outputs.iter().collect::<Vec<_>>();
    order.sort_unstable_by_key(|output| output.number);
    let source_offset = order[0].range.start - ranges[0].start;
    if paths.len() != outputs.len()
        || order.iter().enumerate().any(|(index, output)| {
            output.number != index + 1
                || !output
                    .range
                    .matches_request(ranges[index % ranges.len()], source_offset)
        })
        || !outputs.len().is_multiple_of(ranges.len())
    {
        return Err("下载组件返回的片段顺序或文件名有冲突。请重试，或调整轨道选择".into());
    }
    Ok(paths)
}

pub fn write_subtitles(staging: &Path, outputs: &[ClipOutput], format: &str) -> Result<(), String> {
    let raw = staging.join(SOURCE_SUBTITLES);
    let source_format = if format == "lrc" { "srt" } else { format };
    match fs::symlink_metadata(&raw) {
        Ok(info) if info.is_dir() => {}
        Ok(_) => return Err("无法定位片段字幕目录".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return remove_temporary_downloads(staging);
        }
        Err(error) => return Err(format!("无法读取片段字幕目录。{error}")),
    }
    let entries = fs::read_dir(&raw).map_err(|error| format!("无法读取片段字幕目录。{error}"))?;
    let stems: Vec<_> = outputs
        .iter()
        .filter_map(|output| {
            output
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| (stem, output.range))
        })
        .collect();
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法读取片段字幕。{error}"))?;
        if !entry.file_type().is_ok_and(|info| info.is_file())
            || !entry
                .path()
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(source_format))
        {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        let Some((_, range)) = stems
            .iter()
            .filter(|(stem, _)| {
                name.strip_prefix(stem)
                    .is_some_and(|suffix| suffix.starts_with('.'))
            })
            .max_by_key(|(stem, _)| stem.len())
        else {
            continue;
        };

        let text =
            fs::read_to_string(entry.path()).map_err(|error| format!("无法读取原字幕。{error}"))?;
        let mut output = staging.join(name);
        if format == "lrc" {
            output.set_extension("lrc");
        }
        if let Some(text) = retime(&text, *range, format) {
            let mut temporary = tempfile::NamedTempFile::new_in(&raw)
                .map_err(|error| format!("无法准备片段字幕。{error}"))?;
            temporary
                .write_all(text.as_bytes())
                .map_err(|error| format!("无法写入片段字幕。{error}"))?;
            temporary
                .persist(output)
                .map_err(|error| format!("无法保存片段字幕。{}", error.error))?;
        } else {
            match fs::remove_file(output) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("无法清理空字幕。{error}")),
            }
        }
    }
    fs::remove_dir_all(raw).map_err(|error| format!("无法清理片段源字幕。{error}"))?;
    remove_temporary_downloads(staging)
}

fn remove_temporary_downloads(staging: &Path) -> Result<(), String> {
    match fs::remove_dir_all(subtitle_temp_directory(staging)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法清理片段临时下载目录。{error}")),
    }
}

pub(crate) fn milliseconds(value: &str) -> Option<u64> {
    let (whole, fraction) = value.split_once(['.', ','])?;
    if fraction.is_empty()
        || fraction.len() > 3
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let mut parts = whole.split(':').map(str::parse::<u64>);
    let first = parts.next()?.ok()?;
    let second = parts.next()?.ok()?;
    let seconds = if let Some(last) = parts.next() {
        if parts.next().is_some() {
            return None;
        }
        first
            .checked_mul(3600)?
            .checked_add(second.checked_mul(60)?)?
            .checked_add(last.ok()?)?
    } else {
        first.checked_mul(60)?.checked_add(second)?
    };
    seconds
        .checked_mul(1000)?
        .checked_add(fraction.parse::<u64>().ok()? * 10u64.pow((3 - fraction.len()) as u32))
}

pub(crate) fn stamp(milliseconds: u64, separator: char) -> String {
    format!(
        "{:02}:{:02}:{:02}{separator}{:03}",
        milliseconds / 3_600_000,
        milliseconds / 60_000 % 60,
        milliseconds / 1000 % 60,
        milliseconds % 1000
    )
}

#[derive(Clone, Copy)]
struct SubtitleTimeline {
    start: u64,
    end: u64,
    offset: i64,
}

impl SubtitleTimeline {
    fn shifted(self, milliseconds: u64) -> u64 {
        milliseconds.saturating_add_signed(self.offset)
    }

    fn window(self, start: u64, end: u64) -> Option<(u64, u64)> {
        let start = self.shifted(start).max(self.start);
        let end = self.shifted(end).min(self.end);
        (start < end).then_some((start, end))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct AssEventFields {
    count: usize,
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) text: usize,
}

impl AssEventFields {
    pub(crate) const DEFAULT: Self = Self {
        count: 10,
        start: 1,
        end: 2,
        text: 9,
    };

    pub(crate) fn parse(format: &str) -> Option<Self> {
        let fields: Vec<_> = format.split(',').map(str::trim).collect();
        let position = |name: &str| {
            fields
                .iter()
                .position(|field| field.eq_ignore_ascii_case(name))
        };
        Some(Self {
            count: fields.len(),
            start: position("Start")?,
            end: position("End")?,
            text: position("Text")?,
        })
    }

    pub(crate) fn values(self, values: &str) -> Option<Vec<&str>> {
        // Text may contain commas. Read the declared non-text fields from both ends.
        if values.len() < self.count.saturating_sub(1) {
            return None;
        }
        let mut fields = vec![""; self.count];
        let mut rest = values;
        for field in &mut fields[..self.text] {
            (*field, rest) = rest.split_once(',')?;
        }
        for field in fields[self.text + 1..].iter_mut().rev() {
            (rest, *field) = rest.rsplit_once(',')?;
        }
        fields[self.text] = rest;
        Some(fields)
    }

    fn retimed(self, values: &str, timeline: SubtitleTimeline) -> Option<String> {
        let mut fields = self.values(values)?;
        let start = milliseconds(fields[self.start].trim())?;
        let end = milliseconds(fields[self.end].trim())?;
        let (start, end) = timeline.window(start, end)?;
        let (start, end) = ((start - timeline.start) / 10, (end - timeline.start) / 10);
        if start >= end {
            return None;
        }
        let start_time = ass_stamp(start);
        let end_time = ass_stamp(end);
        fields[self.start] = &start_time;
        fields[self.end] = &end_time;
        Some(fields.join(","))
    }
}

fn ass_stamp(centiseconds: u64) -> String {
    format!(
        "{}:{:02}:{:02}.{:02}",
        centiseconds / 360_000,
        centiseconds / 6000 % 60,
        centiseconds / 100 % 60,
        centiseconds % 100,
    )
}

fn retime_ass(source: &str, timeline: SubtitleTimeline) -> Option<String> {
    let mut result = String::new();
    let mut events_section = false;
    let mut fields = None;
    let mut has_dialogue = false;
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            events_section = trimmed.eq_ignore_ascii_case("[Events]");
            fields = events_section.then_some(AssEventFields::DEFAULT);
        }
        if let Some((kind, values)) = line.split_once(':').filter(|_| events_section) {
            let event_type = kind.trim();
            if event_type.eq_ignore_ascii_case("Format") {
                fields = AssEventFields::parse(values);
            }
            let dialogue = event_type.eq_ignore_ascii_case("Dialogue");
            if dialogue || event_type.eq_ignore_ascii_case("Comment") {
                if let Some(values) = fields.and_then(|fields| fields.retimed(values, timeline)) {
                    result.push_str(kind);
                    result.push(':');
                    result.push_str(&values);
                    result.push('\n');
                    has_dialogue |= dialogue;
                }
                continue;
            }
        }
        result.push_str(line);
        result.push('\n');
    }
    has_dialogue.then_some(result)
}

pub(crate) fn retime(source: &str, range: ClipRange, format: &str) -> Option<String> {
    retime_subtitles(
        source,
        SubtitleTimeline {
            start: (range.start * 1000.0).round() as u64,
            end: (range.end * 1000.0).round() as u64,
            offset: 0,
        },
        format,
    )
}

pub(crate) fn shift_subtitles(
    source: &str,
    offset: i32,
    duration: Option<f64>,
    format: &str,
) -> Option<String> {
    // ASS and SSA store time with centisecond precision.
    let offset = if format == "ass" {
        (f64::from(offset) / 10.0).round() as i64 * 10
    } else {
        i64::from(offset)
    };
    retime_subtitles(
        source,
        SubtitleTimeline {
            start: 0,
            end: duration
                .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
                .map_or(u64::MAX, |seconds| (seconds * 1000.0).round() as u64),
            offset,
        },
        format,
    )
}

pub(crate) fn subtitle_blocks(source: &str) -> impl Iterator<Item = &str> {
    static BLOCK_BREAK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\n(?:[ \t]*\n)+").expect("subtitle block break regex")
    });
    BLOCK_BREAK.split(source)
}

pub(crate) fn caption_timing(line: &str) -> Option<(u64, u64, &str)> {
    let (start, rest) = line.split_once("-->")?;
    let rest = rest.trim();
    let split = rest.find(char::is_whitespace).unwrap_or(rest.len());
    Some((
        milliseconds(start.trim())?,
        milliseconds(&rest[..split])?,
        &rest[split..],
    ))
}

fn retime_subtitles(source: &str, timeline: SubtitleTimeline, format: &str) -> Option<String> {
    let source = source
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    if format == "ass" {
        return retime_ass(&source, timeline);
    }
    let vtt = format == "vtt";
    let mut result = String::new();
    let mut count = 0;
    if vtt {
        result.push_str("WEBVTT\n\n");
    }
    let inline_timestamps = vtt.then(|| {
        regex::Regex::new(r"<(\d{2,}:\d{2}(?::\d{2})?\.\d{3})>").expect("caption timestamp regex")
    });
    for block in subtitle_blocks(&source) {
        let lines = block.lines().collect::<Vec<_>>();
        if vtt
            && lines.first().is_some_and(|line| {
                line.strip_prefix("NOTE")
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t']))
            })
        {
            continue;
        }
        let Some((index, start, end, settings)) =
            lines.iter().enumerate().find_map(|(index, line)| {
                let (start, end, settings) = caption_timing(line)?;
                Some((index, start, end, settings))
            })
        else {
            if vtt && matches!(lines.first(), Some(&"STYLE" | &"REGION")) {
                result.push_str(block);
                result.push_str("\n\n");
            }
            continue;
        };

        let Some((start, end)) = timeline.window(start, end) else {
            continue;
        };
        if lines.len() <= index + 1 {
            continue;
        }
        if format == "lrc" {
            let lyric = lines[index + 1..]
                .iter()
                .map(|line| line.trim())
                .filter(|line| !line.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !lyric.is_empty() {
                let time = (start - timeline.start) / 10;
                result.push_str(&format!(
                    "[{:02}:{:02}.{:02}]{lyric}\n",
                    time / 6000,
                    time / 100 % 60,
                    time % 100
                ));
                count += 1;
            }
            continue;
        }
        count += 1;
        if !vtt {
            result.push_str(&format!("{count}\n"));
        } else if index > 0 {
            result.push_str(lines[index - 1]);
            result.push('\n');
        }
        let separator = if vtt { '.' } else { ',' };
        let start_time = stamp(start - timeline.start, separator);
        let end_time = stamp(end - timeline.start, separator);
        result.push_str(&format!("{start_time} --> {end_time}{settings}\n"));
        for line in &lines[index + 1..] {
            if let Some(regex) = &inline_timestamps {
                result.push_str(&regex.replace_all(line, |captures: &regex::Captures<'_>| {
                    milliseconds(&captures[1])
                        .map(|time| timeline.shifted(time))
                        .filter(|time| start < *time && *time < end)
                        .map(|time| format!("<{}>", stamp(time - timeline.start, '.')))
                        .unwrap_or_default()
                }));
            } else {
                result.push_str(line);
            }
            result.push('\n');
        }
        result.push('\n');
    }
    (count > 0).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_normal_play_time_fragments_at_editor_precision() {
        for (fragment, start, end) in [
            ("t=1.7549,2.8", 1.755, Some(2.8)),
            ("t=npt%3A00%3A00.1%2C00%3A00.5", 0.1, Some(0.5)),
            ("t=npt:01:02:03.003", 3723.003, None),
            ("t=,121.5", 0.0, Some(121.5)),
            ("xywh=0,0,20,20&t=120,02:02.", 120.0, Some(122.0)),
        ] {
            assert_eq!(
                LinkTime::from_fragment(fragment),
                Some(LinkTime { start, end })
            );
        }
        for fragment in [
            "t=0",
            "t=,",
            "t=4,3",
            "t=2.0001,2.0003",
            "t=-1,3",
            "t=3e2",
            "t=1:02",
            "t=00:99",
            "t=3&t=4",
            "t=smpte:0:00:01:00",
            "t=clock:2010-01-01T00:00:05Z",
        ] {
            assert_eq!(LinkTime::from_fragment(fragment), None, "{fragment}");
        }
    }

    #[test]
    fn cuts_subtitles_at_both_boundaries_and_rebases_them() {
        let source = "1\r\n00:00:08,500 --> 00:00:10,100\r\nOpened\r\n\r\n2\r\n00:00:10,500 --> 00:00:12,000\r\nInside\r\n\r\n3\r\n00:00:12,100 --> 00:00:16,000\r\nClosed\r\n\r\n4\r\n00:00:16,000 --> 00:00:17,000\r\nExclude\r\n";
        let actual = retime(
            source,
            ClipRange {
                start: 10.0,
                end: 13.0,
            },
            "srt",
        )
        .unwrap();
        assert!(actual.contains("1\n00:00:00,000 --> 00:00:00,100\nOpened"));
        assert!(actual.contains("2\n00:00:00,500 --> 00:00:02,000\nInside"));
        assert!(actual.contains("3\n00:00:02,100 --> 00:00:03,000\nClosed"));
        assert!(!actual.contains("Exclude"));
        assert!(retime(
            source,
            ClipRange {
                start: 30.0,
                end: 32.0
            },
            "srt"
        )
        .is_none());
    }

    #[test]
    fn retains_vtt_settings_and_rebases_inline_timestamps() {
        let source = "WEBVTT\nX-TIMESTAMP-MAP=LOCAL:00:00:00.000,MPEGTS:0\n\nSTYLE\n::cue { color: lime; }\n\nabc\n00:04.000 --> 00:09.000 position:20%\nBefore<00:05.000> first<00:07.000> second<00:08.900> after\n";
        let actual = retime(
            source,
            ClipRange {
                start: 6.0,
                end: 8.0,
            },
            "vtt",
        )
        .unwrap();
        assert!(actual.starts_with("WEBVTT\n\nSTYLE"));
        assert!(!actual.contains("X-TIMESTAMP-MAP"));
        assert!(actual.contains("abc\n00:00:00.000 --> 00:00:02.000 position:20%"));
        assert!(actual.contains("Before first<00:00:01.000> second after"));
    }

    #[test]
    fn shifts_and_clips_webvtt_cues_with_inline_timestamps() {
        let source = concat!(
            "WEBVTT\r\n\r\nNOTE Internal\r\n00:00.000 --> 00:01.000\r\nNot a cue\r\n \t\r\n",
            "first\r\n00:00.250 --> 00:02.000 align:start\r\n",
            "Intro <00:00.500>detail <00:01.250>last\r\n\r\n",
            "last\r\n00:03.000 --> 00:04.000\r\nFinal\r\n",
        );
        let advanced = shift_subtitles(source, -750, Some(2.0), "vtt").unwrap();
        assert!(advanced.contains("first\n00:00:00.000 --> 00:00:01.250 align:start"));
        assert!(advanced.contains("Intro detail <00:00:00.500>last"));
        assert!(!advanced.contains("Final"));
        assert!(!advanced.contains("Not a cue"));
        let delayed = shift_subtitles(source, 1_500, Some(3.2), "vtt").unwrap();
        assert!(delayed.contains("first\n00:00:01.750 --> 00:00:03.200 align:start"));
        assert!(delayed.contains("Intro <00:00:02.000>detail <00:00:02.750>last"));
        assert!(shift_subtitles(source, -4_000, None, "vtt").is_none());
    }

    #[test]
    fn ass_rebases_declared_event_fields_without_losing_styles_or_commas() {
        let source = concat!(
            "\u{feff}[Script Info]\r\nScriptType: v4.00+\r\nTitle: 剪辑素材\r\n\r\n",
            "[V4+ Styles]\r\nStyle: Default,Noto Sans,40\r\n\r\n",
            "[Events]\r\nFormat: Layer, Text, End, Style, Start\r\n",
            "Dialogue: 0,Ends at the start,0:00:10.00,Default,0:00:09.00\r\n",
            "Dialogue: 1,{\\i1}你好, world,0:00:10.95,Default,0:00:09.81\r\n",
            "Comment: 2,Notes, for editing,0:00:12.08,Default,0:00:11.73\r\n",
            "Dialogue: 3,Reaches past end,0:00:16.00,Default,0:00:12.50\r\n",
            "Dialogue: 4,Starts at the end,0:00:16.00,Default,0:00:13.00\r\n",
            "Dialogue: 5,Invalid time,0:00:16.00,Default,bogus\r\n",
            "\r\n[Fonts]\r\nfontname: test.ttf\r\nencoded\r\n\r\n",
        );
        let actual = retime(
            source,
            ClipRange {
                start: 10.0,
                end: 13.0,
            },
            "ass",
        )
        .unwrap();
        assert!(actual.contains("Title: 剪辑素材\n\n[V4+ Styles]\nStyle: Default,Noto Sans,40"));
        assert!(actual.contains("Format: Layer, Text, End, Style, Start"));
        assert!(actual.contains("Dialogue: 1,{\\i1}你好, world,0:00:00.95,Default,0:00:00.00"));
        assert!(actual.contains("Comment: 2,Notes, for editing,0:00:02.08,Default,0:00:01.73"));
        assert!(actual.contains("Dialogue: 3,Reaches past end,0:00:03.00,Default,0:00:02.50"));
        assert!(actual.ends_with("[Fonts]\nfontname: test.ttf\nencoded\n\n"));
        for unwanted in ["Ends at the start", "Starts at the end", "Invalid time"] {
            assert!(!actual.contains(unwanted));
        }
        assert!(retime(
            source,
            ClipRange {
                start: 11.8,
                end: 12.0
            },
            "ass"
        )
        .is_none());
    }

    #[test]
    fn lrc_includes_partial_cues_and_uses_centisecond_timestamps() {
        let source = concat!(
            "1\n00:00:08,500 --> 00:00:10,005\nEnds at cut\n\n",
            "2\n00:00:09,500 --> 00:00:10,200\n前半句\n后半句\n\n",
            "3\n00:00:10,501 --> 00:00:12,000\nIns ide\n\n",
            "4\n00:00:12,101 --> 00:00:16,000\nLast cue\n\n",
            "5\n00:00:13,007 --> 00:00:14,000\nStarts at cut\n",
        );
        let result = retime(
            source,
            ClipRange {
                start: 10.005,
                end: 13.007,
            },
            "lrc",
        )
        .unwrap();
        assert_eq!(
            result,
            "[00:00.00]前半句 后半句\n[00:00.49]Ins ide\n[00:02.09]Last cue\n"
        );
    }

    #[test]
    fn lrc_uses_numbered_srt_inputs_and_publishes_only_nonempty_lyrics() {
        let temporary = tempfile::tempdir().unwrap();
        let stage = temporary.path();
        let source = stage.join(SOURCE_SUBTITLES);
        fs::create_dir(&source).unwrap();
        fs::create_dir(subtitle_temp_directory(stage)).unwrap();
        for number in 1..=2 {
            fs::write(
                source.join(format!("样本-片段{number:03}.zh.srt")),
                "1\n00:00:04,500 --> 00:00:06,000\n保留此句\n",
            )
            .unwrap();
        }
        fs::write(
            source.join("样本-片段001.zh.lrc"),
            "[00:00.00]不读取 LRC 输入\n",
        )
        .unwrap();
        let stale = stage.join("样本-片段002.zh.lrc");
        fs::write(&stale, "stale").unwrap();
        let outputs = [(1, 5.0, 7.0), (2, 7.0, 8.0)].map(|(number, start, end)| ClipOutput {
            path: stage.join(format!("样本-片段{number:03}.mp4")),
            number,
            range: ClipRange { start, end },
        });
        write_subtitles(stage, &outputs, "lrc").unwrap();
        assert_eq!(
            fs::read_to_string(stage.join("样本-片段001.zh.lrc")).unwrap(),
            "[00:00.00]保留此句\n"
        );
        assert!(!stale.exists());
        assert!(!stage.join("样本-片段001.zh.srt").exists());
        assert!(!source.exists());
        assert!(!subtitle_temp_directory(stage).exists());
    }
}
