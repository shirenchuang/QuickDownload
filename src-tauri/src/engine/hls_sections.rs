use crate::{history_merge, original_media};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};
use tokio::{process::Command, sync::watch};

const SECTION_NUMBER: &str = "%(format_index+1,requested_formats.0.format_index+1)03d";
pub(super) const PRINT_SOURCE_STATE: &str = "before_dl:QD_HLS_SOURCE %(is_live)j %(live_status)s";
pub(super) const PRINT_OUTPUT: &str = r#"after_move:QD_HLS {"index":%(format_index,requested_formats.0.format_index)j,"tracks":%(requested_formats.:.format_index|[])j,"file":%(filepath)j}"#;
pub(super) const OUTPUT_PREFIX: &str = "QD_HLS ";

pub(super) fn template(filename: &str) -> String {
    let name = filename.strip_suffix(".%(ext)s").unwrap_or(filename);
    format!("{name} - HLS {SECTION_NUMBER}.%(ext)s")
}

pub(super) fn set_format(
    command: &mut Command,
    format: &str,
    sections: &[u32],
) -> Result<Option<tempfile::TempDir>, String> {
    if sections.is_empty() {
        command.arg(format!("--format={format}"));
        return Ok(None);
    }
    let format = sections
        .iter()
        .map(|index| format!("({format})[protocol^=m3u8][format_index={index}]"))
        .collect::<Vec<_>>()
        .join(",");
    command.args(["--hls-split-discontinuity", "--downloader", "m3u8:native"]);
    // Leave room for the other arguments on systems with a fixed command-line limit.
    if format.len() <= 16_000 {
        command.arg(format!("--format={format}"));
        return Ok(None);
    }
    let directory = tempfile::tempdir().map_err(|_| "无法准备 HLS 分段选择")?;
    let path = directory.path().join("formats.conf");
    let escaped = format.replace('\\', "\\\\").replace('"', "\\\"");
    std::fs::write(&path, format!("--format \"{escaped}\"\n"))
        .map_err(|_| "无法保存 HLS 分段选择")?;
    command.arg("--config-locations").arg(path);
    Ok(Some(directory))
}

pub(super) fn rejected(line: &str) -> bool {
    line.strip_prefix("QD_HLS_SOURCE ")
        .and_then(|state| state.split_once(' '))
        .is_some_and(|(active, status)| {
            active == "true" || matches!(status, "is_live" | "is_upcoming")
        })
        || (line.starts_with("WARNING:")
            && line.ends_with("extraction will be delegated to ffmpeg"))
}

#[derive(Deserialize)]
pub(super) struct Output {
    index: u32,
    tracks: Vec<u32>,
    file: PathBuf,
}

pub(super) async fn checked_outputs(
    staging: &Path,
    mut outputs: Vec<Output>,
    expected: &[u32],
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Vec<PathBuf>, String> {
    outputs.sort_by_key(|output| output.index);
    if !outputs
        .iter()
        .map(|output| output.index)
        .eq(expected.iter().copied())
        || outputs
            .iter()
            .any(|output| output.tracks.iter().any(|index| *index != output.index))
    {
        return Err("成品分段与所选分段不同，请重新识别 HLS 清单后重试".into());
    }
    let paths = original_media::files_in(
        staging,
        outputs.iter().map(|output| output.file.clone()).collect(),
    )?;
    if paths.len() != expected.len() {
        return Err("所选 HLS 分段的成品文件名发生冲突。".into());
    }
    for (output, path) in outputs.iter().zip(&paths) {
        if output.tracks.len() > 1 {
            history_merge::verify_paired_audio_video(path, ffprobe, cancelled).await?;
        }
    }
    Ok(paths)
}

#[derive(Serialize)]
pub struct Section {
    index: u32,
    heights: BTreeSet<u32>,
}

pub(super) fn from_probe(document: &Value) -> Result<Vec<Section>, String> {
    let document = if let Some(entries) = document["entries"].as_array() {
        let mut media = entries.iter().filter(|entry| entry.is_object());
        let item = media.next().ok_or("找不到可检查的媒体条目")?;
        if media.next().is_some() {
            return Err("请先打开一条媒体，再识别 HLS 分段".into());
        }
        item
    } else {
        document
    };
    if document["is_live"] == true
        || matches!(
            document["live_status"].as_str(),
            Some("is_live" | "is_upcoming")
        )
    {
        return Err("HLS 分段适用于已结束的点播清单".into());
    }

    let mut sections = BTreeMap::<u32, BTreeSet<u32>>::new();
    for format in document["formats"].as_array().into_iter().flatten() {
        if !matches!(format["protocol"].as_str(), Some("m3u8" | "m3u8_native"))
            || format["has_drm"] == true
        {
            continue;
        }
        let Some(index) = u32_value(&format["format_index"]) else {
            continue;
        };
        let heights = sections.entry(index).or_default();
        if let Some(height) = u32_value(&format["height"]).filter(|height| *height > 0) {
            heights.insert(height);
        }
    }
    if sections.len() < 2 {
        return Ok(Vec::new());
    }
    Ok(sections
        .into_iter()
        .map(|(index, heights)| Section { index, heights })
        .collect())
}

fn u32_value(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|number| u32::try_from(number).ok())
}
