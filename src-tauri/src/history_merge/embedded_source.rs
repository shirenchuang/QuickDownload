use super::{ffmpeg_command, local_input_with_formats, probe_output, run, Media, Stream};
use crate::{portable_file, source_comments::MAX_SOURCE_BYTES};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{fs, sync::watch};

pub(super) fn attachment(media: &Media) -> Option<&Stream> {
    if !media
        .format
        .format_name
        .split(',')
        .any(|name| name == "matroska")
    {
        return None;
    }
    let mut matches = media.streams.iter().filter(|stream| {
        let has_tag = |key, expected: &str| {
            stream.tags.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case(key) && value.eq_ignore_ascii_case(expected)
            })
        };
        stream.codec_type == "attachment"
            && has_tag("filename", "info.json")
            && has_tag("mimetype", "application/json")
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

pub(crate) struct Extracted {
    _work: tempfile::TempDir,
    path: PathBuf,
}

impl Extracted {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

pub(crate) async fn extract(
    path: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
) -> Result<Extracted, String> {
    let changed = "成品文件已移动或发生变化，请重新打开成品规格。";
    let before = fs::symlink_metadata(path).await.map_err(|_| changed)?;
    if !before.is_file() {
        return Err(changed.into());
    }
    let (_active, mut cancel) = watch::channel(false);
    let media = probe_output(path, ffprobe, &mut cancel, false).await?;
    let stream = attachment(&media).ok_or("成品中没有可识别的内嵌来源资料。")?;
    let expected = stream
        .parameters
        .get("extradata_size")
        .and_then(serde_json::Value::as_u64)
        .filter(|&bytes| bytes > 0)
        .ok_or("无法核对内嵌来源资料的大小。")?;
    portable_file::check_size(expected, "内嵌来源资料", MAX_SOURCE_BYTES)?;

    let work = tempfile::tempdir().map_err(|_| "无法准备内嵌来源资料的临时目录。")?;
    let extracted = work.path().join("info.json");
    let mut command = ffmpeg_command(ffmpeg, false);
    command
        .arg(format!("-dump_attachment:{}", stream.index))
        .arg(&extracted);
    local_input_with_formats(&mut command, path, "matroska");
    command.args([
        "-map", "0:v:0?", "-map", "0:a:0?", "-c", "copy", "-t", "0", "-f", "null", "-",
    ]);
    tokio::time::timeout(
        Duration::from_secs(10),
        run(command, &mut cancel, "无法读取内嵌来源资料。"),
    )
    .await
    .map_err(|_| "读取内嵌来源资料超时，请重试。")??;
    let after = fs::symlink_metadata(path).await.map_err(|_| changed)?;
    if !after.is_file()
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        return Err(changed.into());
    }
    if !fs::symlink_metadata(&extracted)
        .await
        .is_ok_and(|file| file.is_file() && file.len() == expected)
    {
        return Err("内嵌来源资料不完整，请重新打开成品规格。".into());
    }
    Ok(Extracted {
        _work: work,
        path: extracted,
    })
}
