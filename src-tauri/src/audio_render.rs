use crate::{
    audio_loudness::PLAYBACK_GAIN_TAGS,
    model::{audio_formats::Format, DownloadOptions},
    pack_audio::Encoding,
};
use serde_json::json;
use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::{Builder, TempDir};
use tokio::process::Command;

pub(super) const SOURCE_SUFFIX: &str = ".qd-audio-src";
const SCRATCH: &str = ".quickdownload-normalizing-audio";

pub(super) struct WorkerFiles {
    _plugin: TempDir,
    scratch: Option<PathBuf>,
}

impl Drop for WorkerFiles {
    fn drop(&mut self) {
        if let Some(scratch) = &self.scratch {
            let _ = fs::remove_dir_all(scratch);
        }
    }
}

pub(super) fn configure(
    command: &mut Command,
    options: &DownloadOptions,
    staging: &Path,
    template: &str,
) -> Result<WorkerFiles, String> {
    let error = |error| format!("无法准备音频处理组件。{error}");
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
                package.join("quickdownload_render_audio.py"),
                include_str!("audio_render.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .arg("--plugin-dirs")
        .arg(plugin.path());
    if options.has_clips() {
        command.args([
            "--use-postprocessor",
            "QuickDownloadPcmClipSeek:when=before_dl",
            "--use-postprocessor",
            "QuickDownloadAudioClipChapters:when=post_process",
        ]);
    }
    if !options.renders_audio() {
        return Ok(WorkerFiles {
            _plugin: plugin,
            scratch: None,
        });
    }

    let format = Format::find(&options.audio_format)
        .filter(|format| format.extension.is_some())
        .ok_or("音频处理需要选择固定格式")?;
    let rate = format.rate(options.bitrate, options.audio_quality)?;
    let encoding = Encoding::for_stream(&options.audio_format, format, None, rate);
    let target = options.audio_loudness;
    let encoding = if target.is_some() {
        encoding.at_48khz()
    } else {
        encoding
    };
    let recipe = json!({
        "extension": encoding.extension,
        "outputArgs": encoding.output_arguments(),
        "measure": target.map(|target| target.measure(false)),
        "stereoMeasure": target.map(|target| target.measure(true)),
        "gainTags": PLAYBACK_GAIN_TAGS,
        "mixToStereo": encoding.mixes_to_stereo(Some(3)),
        "opus": options.audio_format == "opus",
        "supportsCover": format.cover,
        "embedCover": options.advanced.embed_cover,
        "sourceSuffix": SOURCE_SUFFIX,
    });
    let scratch = staging.join(SCRATCH);
    match fs::symlink_metadata(&scratch) {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&scratch).map_err(error)?,
        Ok(_) => return Err("音频处理暂存位置被占用。".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(cause) => return Err(error(cause)),
    }
    fs::create_dir(&scratch).map_err(error)?;
    let files = WorkerFiles {
        _plugin: plugin,
        scratch: Some(scratch.clone()),
    };

    let stem = template
        .strip_suffix(".%(ext)s")
        .ok_or("无法准备音频成品文件名")?;
    // yt-dlp must be able to distinguish the original from a previously encoded
    // file with the same extension, including when a later processing step failed.
    command.args(["--output", &format!("{stem}{SOURCE_SUFFIX}.%(ext)s")]);
    for kind in [
        "subtitle",
        "thumbnail",
        "description",
        "annotation",
        "infojson",
        "link",
    ] {
        command.args(["--output", &format!("{kind}:{template}")]);
    }
    command
        .env("QD_AUDIO_RECIPE", recipe.to_string())
        .env("QD_AUDIO_SCRATCH", scratch)
        .args([
            "--use-postprocessor",
            "QuickDownloadRenderAudio:when=post_process",
        ]);
    if !options.advanced.sponsor_remove.is_empty() {
        command.args([
            "--use-postprocessor",
            "QuickDownloadNormalizeAfterCuts:when=before_dl",
        ]);
    }
    Ok(files)
}
