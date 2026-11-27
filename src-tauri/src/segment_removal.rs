use crate::clips::{ClipRange, MAX_RANGES};
use std::{
    fs,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempDir};
use tokio::{process::Command, sync::watch};

pub(crate) const SOURCE_PREFIX: &str = "QD_REMOVE_SOURCE ";
pub(crate) const SOURCE_TEMPLATE: &str =
    r#"before_dl:QD_REMOVE_SOURCE {"duration":%(duration|0)j,"live":%(is_live|false)j}"#;
pub(crate) const RESULT_PREFIX: &str = "QD_REMOVE_RESULT ";
pub(crate) const RESULT_TEMPLATE: &str = "after_move:QD_REMOVE_RESULT %(duration)j";
pub(crate) const WHOLE_VIDEO_WARNING: &str = "You have requested to remove the entire video";
pub(crate) const MISSING_DURATION: &str = "移除片段需要可核对的来源时长。请重新解析链接。";
pub(crate) const WHOLE_VIDEO: &str = "移除片段后需要至少保留一段视频。";
const END_TOLERANCE: f64 = 0.001;
pub(crate) const CHECKPOINT: &str = ".quickdownload-removing-segments";

pub(crate) fn configure(
    command: &mut Command,
    ranges: &[ClipRange],
    staging: &Path,
) -> Result<TempDir, String> {
    let plugin_root = Builder::new()
        .prefix("quickdownload-postprocessor-")
        .tempdir()
        .map_err(|error| format!("无法准备片段处理组件。{error}"))?;
    let package = plugin_root
        .path()
        .join("quickdownload/yt_dlp_plugins/postprocessor");
    fs::create_dir_all(&package)
        .and_then(|()| {
            fs::write(
                package.join("quickdownload_remove_segments.py"),
                include_str!("segment_removal.py"),
            )
        })
        .map_err(|error| format!("无法准备片段处理组件。{error}"))?;
    let values = ranges
        .iter()
        .map(|range| format!("{:.6}-{:.6}", range.start + 0.0, range.end))
        .collect::<Vec<_>>()
        .join(",");
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .env("QD_SEGMENT_REMOVE_CHECKPOINT", staging.join(CHECKPOINT))
        .arg("--plugin-dirs")
        .arg(plugin_root.path())
        .args([
            "--use-postprocessor",
            &format!("QuickDownloadRemoveSegments:ranges={values};when=post_process"),
            "--print",
            SOURCE_TEMPLATE,
            "--print",
            RESULT_TEMPLATE,
            "--no-quiet",
            "--no-simulate",
        ]);
    Ok(plugin_root)
}

pub(crate) fn normalize(ranges: &[ClipRange]) -> Result<Vec<ClipRange>, String> {
    if ranges.len() > MAX_RANGES || ranges.iter().any(|range| !range.valid()) {
        return Err(format!(
            "请填写有效的移除起止时间，每条最多 {MAX_RANGES} 段。"
        ));
    }
    let mut sorted = ranges.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut merged = Vec::<ClipRange>::new();
    for range in sorted {
        if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    Ok(merged)
}

pub(crate) fn expected_duration(
    normalized: &[ClipRange],
    duration: Option<f64>,
) -> Result<f64, String> {
    let duration = duration
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or(MISSING_DURATION)?;
    if normalized
        .last()
        .is_some_and(|range| range.end > duration + END_TOLERANCE || range.start >= duration)
    {
        return Err("移除时间超过了来源视频时长，请调整起止时间。".into());
    }
    let removed: f64 = normalized
        .iter()
        .map(|range| range.end.min(duration) - range.start)
        .sum();
    if duration - removed < END_TOLERANCE {
        return Err(WHOLE_VIDEO.into());
    }
    Ok(duration - removed)
}

pub(crate) async fn verify(
    staging: &Path,
    reported: &[PathBuf],
    expected: f64,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let files = crate::original_media::files_in(staging, reported.to_vec())?;
    for path in files {
        let info = crate::history_merge::inspect_output_cancellable(&path, ffprobe, cancel).await?;
        // Allow for rounded source durations and encoder delay.
        if info
            .duration
            .is_none_or(|duration| (duration - expected).abs() > 1.25)
            || !info.tracks.iter().any(|track| track.kind == "video")
        {
            return Err("成品未通过移除片段的时长校验。请重新解析或检查起止时间。".into());
        }
    }
    Ok(())
}
