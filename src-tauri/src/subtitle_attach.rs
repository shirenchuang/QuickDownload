use crate::{
    history_merge::{self, check_cancel, OutputMedia},
    output_inventory::decode_subtitle_text,
};
use serde::Deserialize;
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};
use tokio::process::Command;
use tokio::sync::watch;

pub(crate) const EXTENSIONS: &[&str] = &["srt", "vtt", "ass", "ssa"];
pub(crate) const MAX_FILES: usize = 12;
const MAX_OFFSET_MILLIS: i32 = 24 * 60 * 60 * 1_000;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const WORK_PREFIX: &str = ".quickdownload-subtitles-";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Container {
    Mkv,
    Mp4,
}

impl Container {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 => "mp4",
        }
    }

    fn muxer(self) -> &'static str {
        match self {
            Self::Mkv => "matroska",
            Self::Mp4 => "mp4",
        }
    }

    fn subtitle_encoder(self, codec: &str) -> Option<&'static str> {
        if self == Self::Mkv
            && matches!(
                codec,
                "ass"
                    | "ssa"
                    | "subrip"
                    | "webvtt"
                    | "dvd_subtitle"
                    | "dvb_subtitle"
                    | "hdmv_pgs_subtitle"
            )
            || self == Self::Mp4 && codec == "mov_text"
        {
            return Some("copy");
        }
        crate::subtitle_export::support(codec)
            .filter(|supported| supported.text)
            .map(|_| match self {
                Self::Mkv => "subrip",
                Self::Mp4 => "mov_text",
            })
    }

    fn set_subtitle_title(self, command: &mut Command, index: usize, title: &str) {
        let tag = match self {
            Self::Mkv => "title",
            Self::Mp4 => "handler_name",
        };
        command.args([&format!("-metadata:s:s:{index}"), &format!("{tag}={title}")]);
    }
}

pub(crate) struct Track {
    pub path: PathBuf,
    pub language: String,
    pub title: String,
    pub offset_millis: i32,
}

struct StagedTrack {
    path: PathBuf,
    demuxer: &'static str,
    label: String,
}

pub(crate) fn file_name(path: &Path) -> Result<String, String> {
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or("字幕文件名无效。")?;
    demuxer(path)
        .ok_or_else(|| format!("「{label}」格式不受支持。请选择 SRT、VTT、ASS 或 SSA。"))?;
    let metadata = fs::symlink_metadata(path).map_err(|_| format!("无法读取字幕「{label}」。"))?;
    if !path.is_absolute() || !metadata.is_file() || !(1..=MAX_BYTES).contains(&metadata.len()) {
        return Err(format!("「{label}」须为非空本地字幕文件，每份最多 4 MiB。"));
    }
    Ok(label)
}

fn demuxer(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "srt" => Some("srt"),
        "vtt" => Some("webvtt"),
        "ass" | "ssa" => Some("ass"),
        _ => None,
    }
}

fn stage(track: &Track, path: PathBuf, duration: Option<f64>) -> Result<StagedTrack, String> {
    let label = file_name(&track.path)?;
    let demuxer = demuxer(&track.path).expect("validated subtitle extension");
    if !track.language.is_empty()
        && (track.language.len() != 3
            || !track.language.bytes().all(|byte| byte.is_ascii_lowercase()))
    {
        return Err(format!(
            "「{label}」的语言请填写三位小写字母，例如 zho、eng 或 jpn。"
        ));
    }
    if track.title.chars().count() > 120 || track.title.chars().any(char::is_control) {
        return Err(format!("「{label}」的轨道名称最多 120 个字符。"));
    }
    if !(-MAX_OFFSET_MILLIS..=MAX_OFFSET_MILLIS).contains(&track.offset_millis) {
        return Err(format!("「{label}」最多可提前或延后 24 小时。"));
    }
    let mut bytes = Vec::new();
    fs::File::open(&track.path)
        .and_then(|file| file.take(MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| format!("无法读取字幕「{label}」。"))?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("「{label}」超过每份 4 MiB 的上限。"));
    }
    let text = decode_subtitle_text(&bytes, false)
        .filter(|text| !text.contains('\0'))
        .ok_or_else(|| {
            format!("「{label}」的文字编码无法读取。请选择 UTF-8 或带 BOM 的 UTF-16 字幕。")
        })?;
    let text = if track.offset_millis == 0 {
        text
    } else {
        let format = if demuxer == "webvtt" { "vtt" } else { demuxer };
        crate::clips::shift_subtitles(&text, track.offset_millis, duration, format).ok_or_else(
            || format!("「{label}」调整后没有可用的字幕。请缩短提前或延后的时间，或检查原字幕。"),
        )?
    };
    fs::write(&path, text).map_err(|_| "无法写入字幕暂存文件。")?;
    Ok(StagedTrack {
        path,
        demuxer,
        label,
    })
}

pub(crate) async fn prepare_for_render(
    track: Track,
    directory: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<&'static str, String> {
    let name = match demuxer(&track.path) {
        Some("srt") => "caption.srt",
        Some("webvtt") => "caption.vtt",
        Some("ass") => "caption.ass",
        _ => return Err("硬字幕支持 SRT、VTT、ASS 或 SSA 文件。".into()),
    };
    let path = directory.join(name);
    let staged = tokio::task::spawn_blocking(move || stage(&track, path, None))
        .await
        .map_err(|_| "无法准备选中的字幕文件。")??;
    verify_caption(&staged, ffprobe, cancel).await?;
    Ok(name)
}

pub(crate) struct Options {
    pub container: Container,
    pub keep_subtitles: bool,
    pub default_track: Option<usize>,
    // Position among audio streams, which is stable across compatibility conversion.
    pub preferred_audio: Option<usize>,
}

pub(crate) async fn attach(
    video: &Path,
    destination: &Path,
    tracks: Vec<Track>,
    options: Options,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    let mut paths = HashSet::new();
    if !(1..=MAX_FILES).contains(&tracks.len())
        || tracks.iter().any(|track| !paths.insert(&track.path))
    {
        return Err(format!("请选择 1 至 {MAX_FILES} 份不同的字幕文件。"));
    }
    if options
        .default_track
        .is_some_and(|index| index >= tracks.len())
    {
        return Err("请选择列表中的默认字幕。".into());
    }
    let parent = destination
        .parent()
        .filter(|path| path.is_dir())
        .ok_or("请选择可用的保存目录。")?;
    if !destination.is_absolute()
        || !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(options.container.extension()))
    {
        return Err("保存文件的扩展名和所选容器不一致。".into());
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err("同名文件已存在，请选择新的文件名。".into());
    }
    if !fs::symlink_metadata(video).is_ok_and(|entry| entry.is_file() && entry.len() > 0) {
        return Err("视频成品已移动、删除或为空。".into());
    }
    let source = history_merge::inspect_output_cancellable(video, ffprobe, cancel).await?;
    if !source.tracks.iter().any(|track| track.kind == "video") {
        return Err("成品没有可用的视频轨道。".into());
    }

    let work = tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(parent)
        .map_err(|_| "无法在保存位置创建字幕暂存目录。")?;
    let directory = work.path().to_path_buf();
    let duration = source.duration;
    let (tracks, staged) = tokio::task::spawn_blocking(move || {
        let staged = tracks
            .iter()
            .enumerate()
            .map(|(i, track)| stage(track, directory.join(format!("track-{i}")), duration))
            .collect::<Result<Vec<_>, _>>()?;
        Ok::<_, String>((tracks, staged))
    })
    .await
    .map_err(|_| "无法准备选中的字幕文件。")??;
    check_cancel(cancel)?;
    let draft =
        tempfile::NamedTempFile::new_in(work.path()).map_err(|_| "无法创建带字幕的视频。")?;
    let mut command = history_merge::ffmpeg_command(ffmpeg, true);
    command.args(["-copyts", "-start_at_zero"]);
    history_merge::local_input(&mut command, video);
    for track in &staged {
        verify_caption(track, ffprobe, cancel).await?;
        command.args(["-f", track.demuxer]);
        history_merge::local_input_with_formats(&mut command, &track.path, track.demuxer);
    }
    let video_mapping = match options.container {
        Container::Mkv => "0:V",
        Container::Mp4 => "0:v",
    };
    command.args(["-map", video_mapping]);
    history_merge::map_audio_for_playback(&mut command, &source.tracks, options.preferred_audio)?;
    command.args(["-map_metadata", "0", "-map_chapters", "0", "-c", "copy"]);
    if options.container == Container::Mkv {
        command.args(["-map", "0:t?", "-default_mode", "passthrough"]);
    } else {
        command.args(["-movflags", "+faststart"]);
    }
    let mut existing = 0;
    if options.keep_subtitles {
        for track in source
            .tracks
            .iter()
            .filter(|track| track.kind == "subtitle")
        {
            let encoder = options
                .container
                .subtitle_encoder(track.codec.as_deref().unwrap_or_default())
                .ok_or_else(|| {
                    format!(
                        "原视频第 {} 条轨道的字幕格式无法写入 {}。可切换容器，或关闭保留原字幕。",
                        track.index + 1,
                        options.container.extension().to_ascii_uppercase()
                    )
                })?;
            command.args([
                "-map",
                &format!("0:{}", track.index),
                &format!("-c:s:{existing}"),
                encoder,
            ]);
            if let Some(title) = track.title.as_deref().filter(|title| !title.contains('\0')) {
                options
                    .container
                    .set_subtitle_title(&mut command, existing, title);
            }
            if options.default_track.is_some() {
                command.args([&format!("-disposition:s:{existing}"), "-default"]);
            }
            existing += 1;
        }
    }
    for (i, track) in tracks.iter().enumerate() {
        let index = existing + i;
        let disposition = if options.default_track == Some(i) {
            "default"
        } else {
            "0"
        };
        let language = if track.language.is_empty() {
            "und"
        } else {
            &track.language
        };
        command.args([
            "-map",
            &format!("{}:s:0", i + 1),
            &format!("-metadata:s:s:{index}"),
            &format!("language={language}"),
            &format!("-disposition:s:{index}"),
            disposition,
        ]);
        if !track.title.is_empty() {
            options
                .container
                .set_subtitle_title(&mut command, index, &track.title);
        }
        if options.container == Container::Mp4 {
            command.args([&format!("-c:s:{index}"), "mov_text"]);
        }
    }
    command
        .args(["-f", options.container.muxer()])
        .arg(draft.path());
    history_merge::run(
        command,
        cancel,
        "无法生成带字幕的视频。请检查字幕时间轴和内容，或选择支持原音视频编码的容器。",
    )
    .await?;
    let output = history_merge::inspect_output_cancellable(draft.path(), ffprobe, cancel).await?;
    validate_output(
        &source,
        &output,
        existing,
        tracks.len(),
        options.default_track,
        options.preferred_audio,
    )?;
    draft
        .as_file()
        .sync_all()
        .map_err(|_| "无法同步带字幕的视频。")?;
    check_cancel(cancel)?;
    draft.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == ErrorKind::AlreadyExists {
            "同名文件已存在，请选择新的文件名。"
        } else {
            "无法保存带字幕的视频，请检查目录权限和磁盘空间。"
        }
    })?;
    Ok(())
}

async fn verify_caption(
    track: &StagedTrack,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut command = history_merge::probe_command(ffprobe, track.demuxer);
    command
        .args([
            "-f",
            track.demuxer,
            "-select_streams",
            "s:0",
            "-read_intervals",
            "%+#1",
            "-show_packets",
            "-show_entries",
            "packet=stream_index",
        ])
        .arg(&track.path);
    let error = format!("「{}」没有可用的字幕，请检查时间轴和内容。", track.label);
    let output = history_merge::run(command, cancel, &error).await?;
    let data: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| error.clone())?;
    if data["packets"].as_array().is_none_or(Vec::is_empty) {
        return Err(error);
    }
    Ok(())
}

fn validate_output(
    source: &OutputMedia,
    output: &OutputMedia,
    existing: usize,
    added: usize,
    default_track: Option<usize>,
    preferred_audio: Option<usize>,
) -> Result<(), String> {
    let codecs = |media: &OutputMedia, kind| {
        media
            .tracks
            .iter()
            .filter(|track| track.kind == kind)
            .map(|track| track.codec.clone())
            .collect::<Vec<_>>()
    };
    let mut audio = codecs(source, "audio");
    if let Some(index) = preferred_audio {
        audio[..=index].rotate_right(1);
        history_merge::check_default_playback_audio(output, audio.len())?;
    }
    if codecs(source, "video") != codecs(output, "video") || audio != codecs(output, "audio") {
        return Err("带字幕的视频未保留全部音视频轨道，保存已停止。".into());
    }
    let subtitles = output
        .tracks
        .iter()
        .filter(|track| track.kind == "subtitle")
        .collect::<Vec<_>>();
    if subtitles.len() != existing + added {
        return Err("部分字幕未写入视频，请检查字幕文件内容。".into());
    }
    if default_track.is_some_and(|index| !subtitles[existing + index].default) {
        return Err("未能设置所选的默认字幕，保存已停止。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::process::Command;

    fn run(tool: &Path, build: impl FnOnce(&mut Command)) -> Vec<u8> {
        let mut command = Command::new(tool);
        command.args(["-v", "error"]);
        build(&mut command);
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn hash(ffmpeg: &Path, path: &Path, stream: &str) -> Vec<u8> {
        run(ffmpeg, |command| {
            command.arg("-i").arg(path).args([
                "-map", stream, "-c", "copy", "-f", "hash", "-hash", "SHA256", "-",
            ]);
        })
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn adds_selectable_subtitles_without_transcoding_the_video_or_audio() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, dir.join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let existing = dir.join("old.srt");
        fs::write(
            &existing,
            "1\n00:00:00,200 --> 00:00:00,600\nExisting line\n",
        )
        .unwrap();
        let metadata = dir.join("chapters.txt");
        fs::write(&metadata, ";FFMETADATA1\ntitle=Lesson\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=4000\ntitle=Part one\n").unwrap();
        let video = dir.join("课程原版.mp4");
        run(ffmpeg, |command| {
            command
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=blue:size=160x90:rate=10:duration=4",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=4",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:duration=4",
                    "-i",
                ])
                .arg(&existing)
                .args(["-f", "ffmetadata", "-i"])
                .arg(&metadata)
                .args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-map",
                    "2:a:0",
                    "-map",
                    "3:s:0",
                    "-map_metadata",
                    "4",
                    "-map_chapters",
                    "4",
                    "-c:v",
                    "libx264",
                    "-bf",
                    "0",
                    "-c:a",
                    "aac",
                    "-c:s",
                    "mov_text",
                    "-metadata:s:s:0",
                    "language=eng",
                    "-disposition:s:0",
                    "default",
                ])
                .arg(&video);
        });

        let source_bytes = fs::read(&video).unwrap();
        let srt = dir.join("校对字幕.SRT");
        let text = "1\n00:00:00,250 --> 00:00:01,500\n提前后在零点前\n\n2\n00:00:01,250 --> 00:00:02,550\n校对字幕\n";
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&srt, &utf16).unwrap();
        let ass = dir.join("版式字幕.ass");
        fs::write(&ass, concat!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: 160\nPlayResY: 90\n",
            "[V4+ Styles]\n",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
            "Style: Bright,Arial,23,&H00FFFF00,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,1,0,2,10,10,10,1\n",
            "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 0,0:00:01.50,0:00:03.00,Bright,,0,0,0,,Bonjour\n",
        )).unwrap();
        let vtt = dir.join("translation.vtt");
        fs::write(
            &vtt,
            "WEBVTT\n\n00:00:02.000 --> 00:00:03.500\nTranslation\n",
        )
        .unwrap();
        let files = || {
            vec![
                Track {
                    path: srt.clone(),
                    title: "校对后".into(),
                    language: "zho".into(),
                    offset_millis: -1_500,
                },
                Track {
                    path: ass.clone(),
                    title: "Sous-titres".into(),
                    language: "fra".into(),
                    offset_millis: -345,
                },
                Track {
                    path: vtt.clone(),
                    title: "English translation".into(),
                    language: "eng".into(),
                    offset_millis: 900,
                },
            ]
        };
        let (sender, mut cancel) = watch::channel(false);

        for (container, keep, expected_codecs) in [
            (
                Container::Mkv,
                true,
                vec!["subrip", "subrip", "ass", "webvtt"],
            ),
            (
                Container::Mp4,
                false,
                vec!["mov_text", "mov_text", "mov_text"],
            ),
        ] {
            let destination = dir.join(format!("多语言成品.{}", container.extension()));
            let options = || Options {
                container,
                keep_subtitles: keep,
                preferred_audio: None,
                default_track: Some(1),
            };
            attach(
                &video,
                &destination,
                files(),
                options(),
                ffmpeg,
                ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            assert!(attach(
                &video,
                &destination,
                files(),
                options(),
                ffmpeg,
                ffprobe,
                &mut cancel
            )
            .await
            .is_err());
            let finished = history_merge::inspect_output(&destination, ffprobe)
                .await
                .unwrap();
            let subtitles = finished
                .tracks
                .iter()
                .filter(|track| track.kind == "subtitle")
                .collect::<Vec<_>>();
            assert_eq!(
                subtitles
                    .iter()
                    .map(|track| track.codec.as_deref().unwrap())
                    .collect::<Vec<_>>(),
                expected_codecs
            );
            let offset = usize::from(keep);
            assert_eq!(subtitles[offset].language.as_deref(), Some("zho"));
            assert_eq!(subtitles[offset].title.as_deref(), Some("校对后"));
            assert_eq!(subtitles[offset + 1].language.as_deref(), Some("fra"));
            assert_eq!(subtitles[offset + 1].title.as_deref(), Some("Sous-titres"));
            assert!(subtitles
                .iter()
                .enumerate()
                .all(|(i, track)| track.default == (i == offset + 1)));
            for stream in ["0:v:0", "0:a:0", "0:a:1"] {
                assert_eq!(
                    hash(ffmpeg, &video, stream),
                    hash(ffmpeg, &destination, stream),
                    "{stream} in {container:?}"
                );
            }
            let captions = run(ffmpeg, |command| {
                command.arg("-i").arg(&destination).args([
                    "-map",
                    &format!("0:s:{offset}"),
                    "-f",
                    "srt",
                    "-",
                ]);
            });
            let captions = String::from_utf8(captions).unwrap();
            assert!(captions.contains("校对字幕"));
            assert!(!captions.contains("提前后在零点前"));
            assert!(
                captions.contains("00:00:00,000 --> 00:00:01,050"),
                "{container:?} {captions}"
            );
            let delayed = run(ffmpeg, |command| {
                command.arg("-i").arg(&destination).args([
                    "-map",
                    &format!("0:s:{}", offset + 2),
                    "-f",
                    "srt",
                    "-",
                ]);
            });
            let delayed = String::from_utf8(delayed).unwrap();
            assert!(
                delayed.contains("00:00:02,900 --> 00:00:04,000\nTranslation"),
                "{container:?} {delayed}"
            );
            let chapter = run(ffprobe, |command| {
                command
                    .args(["-show_chapters", "-show_format", "-of", "json"])
                    .arg(&destination);
            });
            let chapter: Value = serde_json::from_slice(&chapter).unwrap();
            assert_eq!(chapter["chapters"][0]["tags"]["title"], "Part one");
            assert_eq!(chapter["format"]["tags"]["title"], "Lesson");
            if keep {
                let styled = run(ffmpeg, |command| {
                    command
                        .arg("-i")
                        .arg(&destination)
                        .args(["-map", "0:s:2", "-c", "copy", "-f", "ass", "-"]);
                });
                let styled = String::from_utf8(styled).unwrap();
                assert!(
                    styled.contains("Style: Bright")
                        && styled.contains("0:00:01.15,0:00:02.65")
                        && styled.contains("Bonjour")
                );
            }
        }

        let invalid = dir.join("invalid.srt");
        fs::write(&invalid, "1\nthis is not a timestamp\n").unwrap();
        let broken = dir.join("broken.mkv");
        let options = || Options {
            container: Container::Mkv,
            keep_subtitles: true,
            preferred_audio: None,
            default_track: None,
        };
        let font = dir.join("style-font.ttf");
        fs::write(&font, b"Fixture font attachment payload").unwrap();
        let styled_source = dir.join("带字体来源.mkv");
        run(ffmpeg, |command| {
            command
                .arg("-i")
                .arg(dir.join("多语言成品.mkv"))
                .args(["-map", "0", "-c", "copy", "-attach"])
                .arg(&font)
                .args(["-metadata:s:t", "mimetype=application/x-truetype-font"])
                .arg(&styled_source);
        });
        let styled_destination = dir.join("带字体成品.mkv");
        let mut unshifted = files();
        unshifted[0].offset_millis = 0;
        attach(
            &styled_source,
            &styled_destination,
            unshifted,
            options(),
            ffmpeg,
            ffprobe,
            &mut cancel,
        )
        .await
        .unwrap();
        let unshifted_captions = run(ffmpeg, |command| {
            command
                .arg("-i")
                .arg(&styled_destination)
                .args(["-map", "0:s:4", "-f", "srt", "-"]);
        });
        assert!(String::from_utf8(unshifted_captions)
            .unwrap()
            .contains("00:00:01,250 --> 00:00:02,550"));
        let recovered_font = dir.join("recovered.ttf");
        run(ffmpeg, |command| {
            command
                .arg("-dump_attachment:t:0")
                .arg(&recovered_font)
                .arg("-i")
                .arg(&styled_destination)
                .args(["-f", "null", "-"]);
        });
        assert_eq!(fs::read(recovered_font).unwrap(), fs::read(font).unwrap());
        assert!(attach(
            &video,
            &broken,
            vec![Track {
                path: invalid,
                language: String::new(),
                title: String::new(),
                offset_millis: 0,
            }],
            options(),
            ffmpeg,
            ffprobe,
            &mut cancel
        )
        .await
        .is_err());
        assert!(!broken.exists());
        let mut outside = files().remove(0);
        outside.offset_millis = 5_000;
        assert!(attach(
            &video,
            &broken,
            vec![outside],
            options(),
            ffmpeg,
            ffprobe,
            &mut cancel
        )
        .await
        .unwrap_err()
        .contains("调整后没有可用的字幕"));
        assert!(!broken.exists());
        assert_eq!(fs::read(&srt).unwrap(), utf16);
        sender.send_replace(true);
        assert!(attach(
            &video,
            &broken,
            files(),
            options(),
            ffmpeg,
            ffprobe,
            &mut cancel
        )
        .await
        .is_err());
        assert!(!broken.exists());
        assert!(!fs::read_dir(dir)
            .unwrap()
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with(WORK_PREFIX)));
        assert_eq!(source_bytes, fs::read(video).unwrap());
    }
}
