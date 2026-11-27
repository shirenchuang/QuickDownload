use super::{
    check_cancel, ffmpeg_command, local_input_with_formats, probe_output, run, Media, Stream,
};
use crate::media_tags::{track_number, MediaTags};
use std::{fs, path::Path};
use tokio::sync::watch;

mod ogg;

pub(crate) struct Container {
    pub(crate) extension: String,
    muxer: &'static str,
    demuxer: &'static str,
}

impl Container {
    pub(crate) fn for_path(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        let (muxer, demuxer) = match extension.as_str() {
            "mp4" | "m4v" => ("mp4", "mov"),
            "m4a" => ("ipod", "mov"),
            "mov" => ("mov", "mov"),
            "mkv" | "mka" => ("matroska", "matroska"),
            "webm" => ("webm", "matroska"),
            "ogg" | "oga" => ("ogg", "ogg"),
            "opus" => ("opus", "ogg"),
            "mp3" => ("mp3", "mp3"),
            "wav" => ("wav", "wav"),
            "flac" => ("flac", "flac"),
            "aac" => ("adts", "aac"),
            "aif" | "aiff" => ("aiff", "aiff"),
            _ => return None,
        };
        Some(Self {
            extension,
            muxer,
            demuxer,
        })
    }

    pub(super) fn accepts(&self, media: &Media) -> bool {
        media
            .format
            .format_name
            .split(',')
            .any(|format| format == self.demuxer)
            && media
                .streams
                .iter()
                .any(|stream| stream.real_video() || stream.codec_type == "audio")
    }

    pub(crate) fn validate(&self, edits: &MediaTags) -> Result<(), String> {
        edits.validate_edits(self.muxer != "wav")
    }
}

#[derive(Clone)]
struct Edit {
    key: &'static str,
    value: String,
}

impl Edit {
    fn alias(&self) -> Option<&'static str> {
        match self.key {
            "date" => Some("year"),
            "track" => Some("tracknumber"),
            "album_artist" => Some("albumartist"),
            _ => None,
        }
    }
}

fn chapter_track(media: &Media, stream: &Stream) -> bool {
    !media.chapters.is_empty()
        && media
            .format
            .format_name
            .split(',')
            .any(|format| format == "mov")
        && stream.codec_type == "data"
        && stream.codec_name.as_deref() == Some("bin_data")
        && stream
            .parameters
            .get("codec_tag_string")
            .and_then(serde_json::Value::as_str)
            == Some("text")
        && stream
            .tags
            .get("handler_name")
            .is_some_and(|name| name == "SubtitleHandler")
}

fn track_signatures(media: &Media) -> impl Iterator<Item = (&str, Option<&str>, bool)> {
    media
        .streams
        .iter()
        .filter(|stream| !chapter_track(media, stream))
        .map(|stream| {
            (
                stream.codec_type.as_str(),
                stream.codec_name.as_deref(),
                stream.disposition.get("attached_pic").copied() == Some(1),
            )
        })
}

fn close_time(before: Option<&str>, after: Option<&str>) -> bool {
    before == after
        || before.zip(after).is_some_and(|(before, after)| {
            before
                .parse::<f64>()
                .ok()
                .zip(after.parse::<f64>().ok())
                .is_some_and(|(before, after)| (before - after).abs() <= 0.02)
        })
}

pub(crate) async fn export(
    source: &Path,
    destination: &Path,
    container: Container,
    tags: MediaTags,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    container.validate(&tags)?;
    let parent = destination
        .parent()
        .filter(|path| path.is_dir())
        .ok_or("请选择可用的保存目录。")?;
    if !destination.is_absolute()
        || !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(&container.extension))
    {
        return Err("请选择与源文件扩展名一致的本机保存位置。".into());
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err("同名文件已存在，请选择新的文件名。".into());
    }
    if !source.is_absolute()
        || !fs::symlink_metadata(source).is_ok_and(|entry| entry.is_file() && entry.len() > 0)
    {
        return Err("成品文件已移动、删除或为空。".into());
    }
    let before = probe_output(source, ffprobe, cancel, true).await?;
    if !container.accepts(&before) {
        return Err("成品的实际容器与文件扩展名不一致，或没有可用的音视频轨道。".into());
    }
    let edits = tags
        .fields()
        .into_iter()
        .filter_map(|(key, _, raw)| {
            let raw = raw?.trim();
            let value = if key == "track" && !raw.is_empty() {
                track_number(raw)
                    .expect("validated track number")
                    .to_string()
            } else {
                raw.to_owned()
            };
            Some(Edit { key, value })
        })
        .collect::<Vec<_>>();
    let draft = tempfile::Builder::new()
        .prefix(".quickdownload-tags-")
        .tempfile_in(parent)
        .map_err(|_| "无法在保存位置创建标签副本的暂存文件。")?;
    let ogg_codec = (container.demuxer == "ogg")
        .then(|| {
            before
                .audio()
                .and_then(|stream| ogg::Codec::from_name(stream.codec_name.as_deref()))
        })
        .flatten();
    if let Some(codec) = ogg_codec {
        let source = source.to_owned();
        let destination = draft.path().to_owned();
        let changes = edits.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            ogg::copy(&source, &destination, codec, &changes, &cancel)
        })
        .await
        .map_err(|_| "无法复制 Ogg 标签和轨道。")??;
    } else {
        copy_with_ffmpeg(
            source,
            draft.path(),
            &container,
            &before,
            &edits,
            ffmpeg,
            cancel,
        )
        .await?;
    }
    let after = probe_output(draft.path(), ffprobe, cancel, true).await?;
    if !track_signatures(&before).eq(track_signatures(&after))
        || before.chapters.len() != after.chapters.len()
        || !before
            .chapters
            .iter()
            .zip(&after.chapters)
            .all(|(left, right)| {
                left.tags.values().eq(right.tags.values())
                    && close_time(left.start_time.as_deref(), right.start_time.as_deref())
                    && close_time(left.end_time.as_deref(), right.end_time.as_deref())
            })
    {
        return Err("无法完整保留原成品的轨道或章节。".into());
    }
    let old_tags = before.file_tags();
    let new_tags = after.file_tags();
    for ((key, label, old), (_, _, actual)) in old_tags.fields().into_iter().zip(new_tags.fields())
    {
        let expected = edits
            .iter()
            .find(|edit| edit.key == key)
            .map_or(old, |edit| {
                (!edit.value.is_empty()).then_some(edit.value.as_ref())
            });
        if expected != actual {
            return Err(format!("保存的副本未能正确保留或更新{label}标签。"));
        }
    }
    check_cancel(cancel)?;
    draft.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            "同名文件已存在，请选择新的文件名。".into()
        } else {
            format!("无法发布标签副本。{}", error.error)
        }
    })?;
    Ok(())
}

async fn copy_with_ffmpeg(
    source: &Path,
    destination: &Path,
    container: &Container,
    before: &Media,
    edits: &[Edit],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut command = ffmpeg_command(ffmpeg, true);
    command.arg("-copyts");
    local_input_with_formats(&mut command, source, container.demuxer);
    command.args([
        "-map",
        "0",
        "-map_metadata",
        "0",
        "-map_chapters",
        "0",
        "-c",
        "copy",
    ]);
    let mut output_index = 0;
    for stream in &before.streams {
        if container.muxer == "mov" && chapter_track(before, stream) {
            // QuickTime regenerates this data track when writing the mapped chapters.
            command.args(["-map", &format!("-0:{}", stream.index)]);
            continue;
        }
        let flags = stream
            .disposition
            .iter()
            .filter(|(_, flag)| **flag != 0)
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join("+");
        command
            .arg(format!("-disposition:{output_index}"))
            .arg(if flags.is_empty() {
                "0"
            } else {
                flags.as_str()
            });
        output_index += 1;
    }
    match container.muxer {
        "mov" => {
            command.args(["-movflags", "use_metadata_tags"]);
        }
        "matroska" | "webm" => {
            command.args(["-default_mode", "passthrough"]);
        }
        "aiff" | "adts" => {
            command.args(["-write_id3v2", "1"]);
        }
        _ => {}
    }
    let metadata = if container.demuxer == "ogg" {
        "-metadata:s:a:0"
    } else {
        "-metadata"
    };
    for edit in edits {
        if let Some(alias) = edit.alias() {
            command.args([metadata, &format!("{alias}=")]);
        }
        command.args([metadata, &format!("{}={}", edit.key, edit.value)]);
    }
    command.args(["-f", container.muxer]).arg(destination);
    run(
        command,
        cancel,
        "无法复制成品轨道并保存标签，请检查原文件和保存位置。",
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Tools;
    use serde_json::Value;
    use std::{collections::BTreeMap, path::PathBuf, process::Command};

    fn run_tool(tool: &Path, args: impl FnOnce(&mut Command)) -> Vec<u8> {
        let mut command = Command::new(tool);
        args(&mut command);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn packets(probe: &Path, path: &Path) -> BTreeMap<u64, Vec<String>> {
        let value: Value = serde_json::from_slice(&run_tool(probe, |command| {
            command
                .args([
                    "-v",
                    "error",
                    "-show_packets",
                    "-show_data_hash",
                    "sha256",
                    "-show_entries",
                    "packet=codec_type,stream_index,data_hash",
                    "-of",
                    "json",
                ])
                .arg(path);
        }))
        .unwrap();
        let mut hashes = BTreeMap::<u64, Vec<String>>::new();
        for packet in value["packets"].as_array().unwrap() {
            if matches!(
                packet["codec_type"].as_str(),
                Some("video" | "audio" | "subtitle")
            ) {
                hashes
                    .entry(packet["stream_index"].as_u64().unwrap())
                    .or_default()
                    .push(packet["data_hash"].as_str().unwrap().into());
            }
        }
        assert!(!hashes.is_empty());
        hashes
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn ogg_tag_copies_preserve_multiple_covers_and_audio_timing() {
        // PNG art in FLAC picture blocks, as stored in Vorbis comments.
        const FRONT: &str = "AAAAAwAAAAlpbWFnZS9wbmcAAAAAAAAAGAAAABAAAAAYAAAAAAAAAGqJUE5HDQoaCgAAAA1JSERSAAAAGAAAABAIAgAAAINGKMIAAAAJcEhZcwAAAAEAAAABAE8lxNYAAAAcSURBVHicY2Rg+MtADcBCFVNGDRo1aNSgEWwQABGkATsyzlApAAAAAElFTkSuQmCC";
        const BACK: &str = "AAAABAAAAAlpbWFnZS9wbmcAAAAAAAAAHAAAABIAAAAYAAAAAAAAAGyJUE5HDQoaCgAAAA1JSERSAAAAHAAAABIIAgAAAMdlKbMAAAAJcEhZcwAAAAEAAAABAE8lxNYAAAAeSURBVHicY/zDQH3AQgMzRw0dNXTU0FFDRw2lEgAAuJ4BQuK3FsAAAAAASUVORK5CYII=";
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, work.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let (signal, mut cancel) = watch::channel(false);
            for (ext, encoder, codec) in [
                ("opus", "libopus", ogg::Codec::Opus),
                ("ogg", "libvorbis", ogg::Codec::Vorbis),
            ] {
                let audio = work.path().join(format!("input.{ext}"));
                let source = work.path().join(format!("covered.{ext}"));
                let destination = work.path().join(format!("tags.{ext}"));
                run_tool(ffmpeg, |command| {
                    command
                        .args([
                            "-v",
                            "error",
                            "-f",
                            "lavfi",
                            "-i",
                            "sine=frequency=700:duration=2.75",
                            "-c:a",
                            encoder,
                            "-metadata",
                            "title=原节目",
                            "-metadata",
                            "artist=原作者",
                            "-metadata",
                            "album=原专辑",
                        ])
                        .arg(&audio);
                });
                let original_comments = [
                    Edit {
                        key: "metadata_block_picture",
                        value: FRONT.into(),
                    },
                    Edit {
                        key: "metadata_block_picture",
                        value: BACK.into(),
                    },
                    Edit {
                        key: "description",
                        value: "留存说明".into(),
                    },
                ];
                ogg::copy(&audio, &source, codec, &original_comments, &cancel).unwrap();
                let before = probe_output(&source, ffprobe, &mut cancel, true)
                    .await
                    .unwrap();
                assert_eq!(
                    before
                        .streams
                        .iter()
                        .filter(|stream| stream.disposition.get("attached_pic").copied() == Some(1))
                        .count(),
                    2
                );
                let original = fs::read(&source).unwrap();
                let container = Container::for_path(&source).unwrap();
                let edits = MediaTags {
                    title: Some("归档节目".into()),
                    artist: Some(String::new()),
                    album_artist: Some("节目工作室".into()),
                    track: Some("006".into()),
                    ..Default::default()
                };
                export(
                    &source,
                    &destination,
                    container,
                    edits,
                    ffmpeg,
                    ffprobe,
                    &mut cancel,
                )
                .await
                .unwrap();
                assert_eq!(fs::read(&source).unwrap(), original);
                assert_eq!(packets(ffprobe, &source), packets(ffprobe, &destination));
                let timeline = |path: &Path| {
                    let report: Value = serde_json::from_slice(&run_tool(ffprobe, |command| {
                        command
                            .args([
                                "-v",
                                "error",
                                "-select_streams",
                                "a",
                                "-show_packets",
                                "-show_entries",
                                "packet=pts,dts,duration",
                                "-of",
                                "json",
                            ])
                            .arg(path);
                    }))
                    .unwrap();
                    report["packets"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|packet| {
                            let trim = packet["side_data_list"].as_array().and_then(|items| {
                                items
                                    .iter()
                                    .find(|side| side["side_data_type"] == "Skip Samples")
                            });
                            (
                                packet["pts"].as_i64(),
                                packet["dts"].as_i64(),
                                packet["duration"].as_i64(),
                                trim.cloned(),
                            )
                        })
                        .collect::<Vec<_>>()
                };
                assert!(
                    timeline(&source) == timeline(&destination),
                    "{ext}: audio timeline changed"
                );
                let after = probe_output(&destination, ffprobe, &mut cancel, true)
                    .await
                    .unwrap();
                let after_tags = after.file_tags();
                assert_eq!(after_tags.album.as_deref(), Some("原专辑"));
                assert_eq!(after_tags.album_artist.as_deref(), Some("节目工作室"));
                assert_eq!(after_tags.title.as_deref(), Some("归档节目"));
                assert_eq!(after_tags.artist, None);
                assert_eq!(after_tags.track.as_deref(), Some("6"));
                let saved = fs::read(&destination).unwrap();
                assert!(saved
                    .windows("DESCRIPTION=留存说明".len())
                    .any(|entry| entry == "DESCRIPTION=留存说明".as_bytes()));
            }
            drop(signal);
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn tag_copies_preserve_encoded_packets_chapters_and_originals() {
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, work.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let chapters = work.path().join("chapters.txt");
            fs::write(&chapters, ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=开头\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=结尾\n").unwrap();
            let subtitles = work.path().join("subtitles.srt");
            fs::write(&subtitles, "1\n00:00:00,100 --> 00:00:00,700\n保留字幕\n").unwrap();
            let cover = work.path().join("cover.png");
            run_tool(ffmpeg, |command| {
                command
                    .args([
                        "-v",
                        "error",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=c=blue:s=32x32",
                        "-frames:v",
                        "1",
                        "-update",
                        "1",
                    ])
                    .arg(&cover);
            });
            for (ext, codec) in [
                ("mp4", "aac"),
                ("mov", "aac"),
                ("mkv", "flac"),
                ("webm", "libopus"),
                ("mp3", "libmp3lame"),
                ("m4a", "aac"),
                ("flac", "flac"),
                ("opus", "libopus"),
                ("ogg", "libvorbis"),
                ("wav", "pcm_s16le"),
                ("aiff", "pcm_s16be"),
                ("aac", "aac"),
            ] {
                let source = work.path().join(format!("source.{ext}"));
                let destination = work.path().join(format!("copy.{ext}"));
                let container = Container::for_path(&source).unwrap();
                run_tool(ffmpeg, |command| {
                    command.args([
                        "-v",
                        "error",
                        "-f",
                        "lavfi",
                        "-i",
                        "sine=frequency=700:duration=1",
                    ]);
                    if matches!(ext, "mp4" | "mov" | "mkv") {
                        command
                            .args(["-f", "lavfi", "-i", "testsrc2=s=64x48:r=20:d=1", "-i"])
                            .arg(&chapters)
                            .arg("-i")
                            .arg(&subtitles);
                        command.args([
                            "-map",
                            "1:v",
                            "-map",
                            "0:a",
                            "-map",
                            "0:a",
                            "-map",
                            "3:s",
                            "-map_chapters",
                            "2",
                            "-c:v",
                            "libx264",
                            "-metadata:s:a:1",
                            "language=eng",
                            "-c:s",
                            if ext == "mkv" { "srt" } else { "mov_text" },
                        ]);
                    }
                    if matches!(ext, "mp3" | "m4a" | "flac") {
                        command.arg("-i").arg(&cover).args([
                            "-map",
                            "0:a",
                            "-map",
                            "1:v",
                            "-c:v",
                            "copy",
                            "-disposition:v",
                            "attached_pic",
                        ]);
                    }
                    if matches!(ext, "aiff" | "aac") {
                        command.args(["-write_id3v2", "1"]);
                    }
                    command
                        .args([
                            "-c:a",
                            codec,
                            "-metadata",
                            "title=原素材",
                            "-metadata",
                            "artist=旧作者",
                            "-metadata",
                            "album=原专辑",
                            "-metadata",
                            "date=2024",
                            "-f",
                            container.muxer,
                        ])
                        .arg(&source);
                });
                let original = fs::read(&source).unwrap();
                let edits = MediaTags {
                    title: Some("采访 1: 开场 100%".into()),
                    artist: Some(String::new()),
                    track: Some("016".into()),
                    ..Default::default()
                };
                let (signal, mut cancel) = watch::channel(false);
                export(
                    &source,
                    &destination,
                    container,
                    edits.clone(),
                    ffmpeg,
                    ffprobe,
                    &mut cancel,
                )
                .await
                .unwrap_or_else(|error| panic!("{ext}: {error}"));
                assert_eq!(fs::read(&source).unwrap(), original, "{ext}");
                assert_eq!(
                    packets(ffprobe, &source),
                    packets(ffprobe, &destination),
                    "{ext}"
                );
                let result = probe_output(&destination, ffprobe, &mut cancel, true)
                    .await
                    .unwrap();
                let tags = result.file_tags();
                assert_eq!(tags.title.as_deref(), Some("采访 1: 开场 100%"));
                assert_eq!(tags.artist, None);
                assert_eq!(tags.track.as_deref(), Some("16"));
                assert_eq!(tags.album.as_deref(), Some("原专辑"));
                assert_eq!(tags.date.as_deref(), Some("2024"));
                if matches!(ext, "mp4" | "mov" | "mkv") {
                    assert_eq!(result.chapters.len(), 2);
                    assert_eq!(
                        result.streams[2].tags.get("language").map(String::as_str),
                        Some("eng")
                    );
                }
                let collision = export(
                    &source,
                    &destination,
                    Container::for_path(&source).unwrap(),
                    edits.clone(),
                    ffmpeg,
                    ffprobe,
                    &mut cancel,
                )
                .await;
                assert!(collision.unwrap_err().contains("同名文件"));
                signal.send_replace(true);
                let unused = work.path().join(format!("cancelled.{ext}"));
                assert!(export(
                    &source,
                    &unused,
                    Container::for_path(&source).unwrap(),
                    edits,
                    ffmpeg,
                    ffprobe,
                    &mut cancel
                )
                .await
                .is_err());
                assert!(!unused.exists());
            }
        });
    }
}
