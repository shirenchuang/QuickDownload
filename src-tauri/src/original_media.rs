use serde::Deserialize;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{process::Command, sync::watch};

pub const VIDEO_CONTAINER: &str = "original";
pub const AUDIO_FORMAT: &str = "original";

pub(crate) fn original_audio_extension(codec: Option<&str>) -> &'static str {
    match codec {
        Some("aac" | "alac") => "m4a",
        Some("mp3") => "mp3",
        Some("opus") => "opus",
        Some("vorbis") => "ogg",
        Some("flac") => "flac",
        Some("ac3") => "ac3",
        Some("eac3") => "eac3",
        _ => "mka",
    }
}

pub fn files_in(staging: &Path, paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let directory = staging
        .canonicalize()
        .map_err(|error| format!("无法读取原始媒体目录。{error}"))?;
    let mut files = Vec::new();
    for path in paths {
        let parent = path.parent().and_then(|parent| parent.canonicalize().ok());
        if parent.as_ref() != Some(&directory) {
            return Err("下载组件返回了成品目录以外的文件".into());
        }
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| format!("无法读取原始媒体文件。{error}"))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err("下载组件未生成有效的原始媒体文件".into());
        }
        let path = staging.join(path.file_name().ok_or("无法读取原始媒体文件名")?);
        if !files.contains(&path) {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Err("下载组件未返回原始媒体成品".into());
    }
    Ok(files)
}

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    codec_type: String,
    codec_name: Option<String>,
    #[serde(default)]
    disposition: Disposition,
}

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

fn tool(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}

pub async fn preserve_audio(
    path: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
    preserve_server_time: bool,
    keep_source: bool,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    if *cancelled.borrow() {
        return Err("任务已暂停".into());
    }
    let mut probe = tool(ffprobe);
    probe
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,codec_name:stream_disposition=attached_pic",
            "-of",
            "json",
        ])
        .arg(path);
    let result = tokio::select! {
        _ = cancelled.changed() => return Err("任务已暂停".into()),
        result = probe.output() => result.map_err(|error| format!("无法检查原始音轨。{error}"))?,
    };
    if !result.status.success() {
        return Err("无法读取原始媒体的音轨".into());
    }
    let probe: Probe =
        serde_json::from_slice(&result.stdout).map_err(|_| "无法读取原始媒体的音轨信息")?;
    let audio: Vec<_> = probe
        .streams
        .iter()
        .filter(|stream| stream.codec_type == "audio")
        .collect();
    if audio.is_empty() {
        return Err("源媒体没有音轨".into());
    }
    if !probe
        .streams
        .iter()
        .any(|stream| match stream.codec_type.as_str() {
            "audio" | "attachment" => false,
            "video" => stream.disposition.attached_pic == 0,
            _ => true,
        })
    {
        return Ok(path.to_owned());
    }
    let extension = match audio.as_slice() {
        [track] => original_audio_extension(track.codec_name.as_deref()),
        _ => "mka",
    };
    let directory = path.parent().ok_or("无法定位原始音轨成品目录")?;
    if keep_source && !has_conversion_input(directory, path)? {
        crate::editing_video::preserve_source(path, preserve_server_time, cancelled).await?;
    }
    let output = path.with_extension(extension);
    let suffix = format!(".{extension}");
    let temporary = tempfile::Builder::new()
        .prefix(".quickdownload-audio-")
        .suffix(&suffix)
        .tempfile_in(directory)
        .map_err(|error| format!("无法准备原始音轨文件。{error}"))?;
    let mut ffmpeg = tool(ffmpeg);
    ffmpeg
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:a",
            "-map_metadata",
            "0",
            "-map_chapters",
            "0",
            "-c:a",
            "copy",
        ])
        .arg(temporary.path());
    let result = tokio::select! {
        _ = cancelled.changed() => return Err("任务已暂停".into()),
        result = ffmpeg.output() => result.map_err(|error| format!("无法启动原始音轨提取。{error}"))?,
    };
    if !result.status.success() {
        return Err("无法以原始编码保存这条音轨，请选择固定的音频格式".into());
    }
    if preserve_server_time {
        crate::file_times::inherit_modified(path, temporary.as_file());
    }
    temporary
        .persist(&output)
        .map_err(|error| format!("无法保存原始音轨。{}", error.error))?;
    if output != path {
        fs::remove_file(path).map_err(|error| format!("无法清理临时媒体文件。{error}"))?;
    }
    Ok(output)
}

fn has_conversion_input(directory: &Path, source: &Path) -> Result<bool, String> {
    let Some(folder) = crate::output_inventory::editing_source_directory(directory)? else {
        return Ok(false);
    };
    let files = fs::read_dir(folder).map_err(|error| format!("无法核对转换前的媒体。{error}"))?;
    Ok(files.filter_map(Result::ok).any(|file| {
        file.path().file_stem() == source.file_stem()
            && file.file_type().is_ok_and(|kind| kind.is_file())
            && file
                .metadata()
                .is_ok_and(|data| data.is_file() && data.len() > 0)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_nonempty_direct_files_inside_staging() {
        let temporary = tempfile::tempdir().unwrap();
        let staging = temporary.path().join("staging");
        fs::create_dir(&staging).unwrap();
        let actual = staging.join("actual.format");
        let outside = temporary.path().join("outside.mkv");
        fs::write(&actual, b"file").unwrap();
        fs::write(&outside, b"other").unwrap();
        let empty = staging.join("empty");
        fs::File::create(&empty).unwrap();
        assert_eq!(
            files_in(&staging, vec![actual.clone(), actual.clone()]).unwrap(),
            vec![actual]
        );
        assert!(files_in(&staging, vec![outside]).is_err());
        assert!(files_in(&staging, vec![empty]).is_err());
        assert!(files_in(&staging, vec![]).is_err());
    }
}
