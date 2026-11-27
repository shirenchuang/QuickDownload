use std::{fs, path::Path};
use tempfile::{Builder, TempDir};
use tokio::process::Command;

pub(crate) fn configure(
    command: &mut Command,
    staging: &Path,
    transfer: &Path,
    audio_input_suffix: &str,
) -> Result<TempDir, String> {
    let error = |error| format!("无法准备转换前媒体保存组件。{error}");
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
                package.join("quickdownload_media_source.py"),
                include_str!("media_source.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .env("QD_MEDIA_SOURCE_ROOT", staging)
        .env("QD_MEDIA_SOURCE_INPUT", transfer)
        .env(
            "QD_MEDIA_SOURCE_FOLDER",
            crate::output_inventory::EDITING_SOURCES,
        )
        .env("QD_MEDIA_SOURCE_SUFFIX", audio_input_suffix)
        .arg("--plugin-dirs")
        .arg(plugin.path())
        .args([
            "--use-postprocessor",
            "QuickDownloadKeepMediaSource:when=after_move",
        ]);
    Ok(plugin)
}
