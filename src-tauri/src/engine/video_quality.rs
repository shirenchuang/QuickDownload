use std::fs;
use tempfile::{Builder, TempDir};
use tokio::process::Command;

pub(super) fn configure(command: &mut Command) -> Result<TempDir, String> {
    let error = |error| format!("无法准备视频画质筛选。{error}");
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
                package.join("quickdownload_video_quality.py"),
                include_str!("video_quality.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .arg("--plugin-dirs")
        .arg(plugin.path())
        .args([
            "--use-postprocessor",
            "QuickDownloadVideoQuality:when=pre_process",
        ]);
    Ok(plugin)
}
