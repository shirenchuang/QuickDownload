use crate::{model::DownloadOptions, output_inventory::output_subdirectory};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempDir};
use tokio::process::Command;

pub(crate) fn enabled(options: &DownloadOptions) -> bool {
    options.keep_source_tracks
        && options.wants_video()
        && !options.has_clips()
        && options.hls_sections.is_empty()
        && !options.record_live
        && options.live_limit_seconds.is_none()
        && !options.advanced.live_from_start
        && options.advanced.wait_for_video.is_none()
        && options.advanced.chapter_filter().is_none()
        && options.remove_ranges.is_empty()
}

pub(crate) fn directory_name(ascii: bool) -> &'static str {
    if ascii {
        "source-tracks"
    } else {
        "原始轨道"
    }
}

pub(crate) fn is_checkpoint(name: &OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with(".quickdownload-source-tracks-"))
}

pub(crate) fn finish(root: &Path) -> Result<(), String> {
    let error = |error| format!("无法核对原始轨道的暂存记录。{error}");
    for entry in fs::read_dir(root).map_err(error)? {
        let entry = entry.map_err(error)?;
        if !is_checkpoint(&entry.file_name()) {
            continue;
        }
        let path = entry.path();
        if path.extension() != Some(OsStr::new("tmp"))
            || !entry.file_type().map_err(error)?.is_file()
        {
            return Err("还有原始轨道未保存。请检查暂存位置后重试。".into());
        }
        fs::remove_file(path).map_err(error)?;
    }
    Ok(())
}

pub(crate) fn track_directories(
    root: &Path,
    options: &DownloadOptions,
) -> Result<Vec<(&'static str, &'static str, PathBuf)>, String> {
    if !enabled(options) {
        return Ok(Vec::new());
    }
    let name = directory_name(options.advanced.ascii_filenames);
    let Some(directory) = output_subdirectory(root, name)? else {
        return Ok(Vec::new());
    };
    ["video", "audio"]
        .into_iter()
        .filter_map(|kind| {
            output_subdirectory(&directory, kind)
                .transpose()
                .map(|result| result.map(|path| (name, kind, path)))
        })
        .collect()
}

pub(crate) fn configure(
    command: &mut Command,
    staging: &Path,
    input: &Path,
    ascii: bool,
) -> Result<TempDir, String> {
    let error = |error| format!("无法准备原始轨道保存组件。{error}");
    let plugin = Builder::new()
        .prefix("quickdownload-postprocessor-")
        .tempdir()
        .map_err(error)?;
    let package = plugin
        .path()
        .join("quickdownload/yt_dlp_plugins/postprocessor");
    fs::create_dir_all(&package)
        .and_then(|()| {
            fs::write(
                package.join("quickdownload_source_tracks.py"),
                include_str!("source_tracks.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .env("QD_SOURCE_TRACKS_ROOT", staging)
        .env("QD_SOURCE_TRACKS_INPUT", input)
        .env("QD_SOURCE_TRACKS_FOLDER", directory_name(ascii))
        .arg("--plugin-dirs")
        .arg(plugin.path())
        .args([
            "--compat-options",
            "no-direct-merge",
            "--use-postprocessor",
            "QuickDownloadSourceTracks:when=post_process",
        ]);
    Ok(plugin)
}
