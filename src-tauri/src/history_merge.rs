use crate::media_tags::MediaTags;
pub(crate) mod embedded_source;
pub(crate) mod tag_copy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::watch,
};

const CANCELLED: &str = "合并已取消";
pub(crate) const WORK_PREFIX: &str = ".quickdownload-merge-";
const COPY_ADVICE: &str = "请选择兼容合并，或检查每段视频的轨道与时间轴。";
const DIRECT_DEMUXERS: &str = "mov,matroska,mpegts,mpeg,avi,flv,asf,asf_o,ogg,mxf,nut,rm";
const CONCAT_DEMUXERS: &str = "concat,mov,matroska,mpegts,mpeg,avi,flv,asf,asf_o,ogg,mxf,nut,rm";
const PROBE_LIMIT: u64 = 512 * 1024;
const LOG_LIMIT: u64 = 64 * 1024;
const COMPATIBLE_TOLERANCE: f64 = 0.08;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MergeMode {
    Copy,
    Compatible,
}

impl MergeMode {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Copy => "mkv",
            Self::Compatible => "mp4",
        }
    }
}

#[derive(Deserialize)]
struct Media {
    streams: Vec<Stream>,
    format: Format,
    #[serde(default)]
    chapters: Vec<ProbeChapter>,
}

#[derive(Deserialize)]
struct ProbeChapter {
    start_time: Option<String>,
    end_time: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
}

impl ProbeChapter {
    fn chapter(self) -> Option<crate::model::Chapter> {
        let start = self
            .start_time?
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)?;
        let title = self
            .tags
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("title"))
            .map(|(_, title)| title.as_str())
            .unwrap_or_default();
        let end = self
            .end_time
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|value| value.is_finite() && *value > start);
        Some(crate::model::Chapter {
            title: crate::chapter_export::title(title),
            start,
            end,
        })
    }
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    duration: Option<String>,
    start_time: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
}

impl Format {
    fn duration(&self) -> Option<f64> {
        self.duration
            .as_ref()?
            .parse()
            .ok()
            .filter(|value: &f64| value.is_finite() && *value > 0.0)
    }
}

#[derive(Deserialize)]
struct Stream {
    index: usize,
    codec_type: String,
    codec_name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    sample_aspect_ratio: Option<String>,
    color_transfer: Option<String>,
    start_time: Option<String>,
    duration: Option<String>,
    #[serde(default)]
    tags: BTreeMap<String, String>,
    #[serde(default)]
    disposition: BTreeMap<String, u32>,
    #[serde(default)]
    side_data_list: Vec<Value>,
    #[serde(flatten)]
    parameters: BTreeMap<String, Value>,
}

impl Stream {
    fn real_video(&self) -> bool {
        self.codec_type == "video"
            && self.disposition.get("attached_pic").copied().unwrap_or(0) == 0
    }

    fn can_copy_to_mkv(&self) -> bool {
        let codec = self.codec_name.as_deref();
        if !self
            .parameters
            .get("time_base")
            .and_then(Value::as_str)
            .is_some_and(valid_time_base)
        {
            return false;
        }
        if matches!(
            codec,
            Some("h264" | "hevc" | "av1" | "aac" | "opus" | "vorbis" | "flac" | "alac")
        ) && self
            .parameters
            .get("extradata_hash")
            .and_then(Value::as_str)
            .is_none_or(|value| value.is_empty())
        {
            return false;
        }
        match self.codec_type.as_str() {
            "video" => {
                self.real_video()
                    && self.width.is_some_and(|width| width > 0)
                    && self.height.is_some_and(|height| height > 0)
                    && !self
                        .side_data_list
                        .iter()
                        .any(|side| side["side_data_type"] == "Display Matrix")
                    && matches!(
                        codec,
                        Some(
                            "h264"
                                | "hevc"
                                | "av1"
                                | "vp8"
                                | "vp9"
                                | "mpeg4"
                                | "mpeg2video"
                                | "mpeg1video"
                                | "mjpeg"
                                | "ffv1"
                                | "theora"
                        )
                    )
            }
            "audio" => {
                self.parameters
                    .get("channels")
                    .and_then(Value::as_u64)
                    .is_some_and(|channels| channels > 0)
                    && self
                        .parameters
                        .get("sample_rate")
                        .and_then(Value::as_str)
                        .and_then(|rate| rate.parse::<u32>().ok())
                        .is_some_and(|rate| rate > 0)
                    && matches!(
                        codec,
                        Some(
                            "aac"
                                | "opus"
                                | "vorbis"
                                | "mp3"
                                | "mp2"
                                | "ac3"
                                | "eac3"
                                | "flac"
                                | "alac"
                                | "dts"
                                | "pcm_s16le"
                                | "pcm_s24le"
                                | "pcm_s32le"
                                | "pcm_s16be"
                                | "pcm_s24be"
                                | "pcm_s32be"
                                | "pcm_f32le"
                                | "pcm_f64le"
                        )
                    )
            }
            "subtitle" => matches!(
                codec,
                Some(
                    "subrip"
                        | "ass"
                        | "ssa"
                        | "webvtt"
                        | "dvd_subtitle"
                        | "dvb_subtitle"
                        | "hdmv_pgs_subtitle"
                )
            ),
            _ => false,
        }
    }

    fn same_copy_configuration(&self, other: &Self) -> bool {
        self.index == other.index
            && self.codec_type == other.codec_type
            && self.codec_name == other.codec_name
            && self.width == other.width
            && self.height == other.height
            && self.sample_aspect_ratio == other.sample_aspect_ratio
            && self.color_transfer == other.color_transfer
            && self.disposition == other.disposition
            && self.side_data_list == other.side_data_list
            && self.tags.get("language") == other.tags.get("language")
            && self.parameters == other.parameters
    }

    fn is_hdr(&self) -> bool {
        matches!(
            self.color_transfer.as_deref(),
            Some("smpte2084" | "arib-std-b67")
        )
    }
}

impl Media {
    fn video(&self) -> Result<&Stream, String> {
        self.streams
            .iter()
            .find(|stream| stream.real_video())
            .ok_or_else(|| "没有可合并的视频轨道".into())
    }

    fn audio(&self) -> Option<&Stream> {
        self.streams
            .iter()
            .find(|stream| stream.codec_type == "audio")
    }

    fn stream_end(&self, stream: &Stream) -> Option<f64> {
        let origin = seconds(self.format.start_time.as_deref()).unwrap_or_default();
        let start_time = seconds(stream.start_time.as_deref()).unwrap_or(origin);
        let stream_end = seconds(stream.duration.as_deref())
            .filter(|duration| *duration > 0.0)
            .map(|duration| start_time + duration)
            .or_else(|| {
                stream
                    .tags
                    .get("DURATION")
                    .and_then(|value| clock_seconds(value))
            })?;
        let end = stream_end - origin;
        (end.is_finite() && end > 0.0).then_some(end)
    }

    fn matches_timeline(&self, expected: f64) -> bool {
        self.format
            .duration()
            .is_some_and(|duration| (duration - expected).abs() <= COMPATIBLE_TOLERANCE)
            && self.streams.iter().all(|stream| {
                self.stream_end(stream)
                    .is_some_and(|end| (end - expected).abs() <= COMPATIBLE_TOLERANCE)
            })
    }
}

pub async fn merge(
    inputs: &[PathBuf],
    output: &Path,
    mode: MergeMode,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    if !(2..=24).contains(&inputs.len()) {
        return Err("请选择 2 到 24 个视频".into());
    }
    let parent = output
        .parent()
        .filter(|parent| parent.is_dir())
        .ok_or("请选择有效的合并保存目录")?;
    if !output.is_absolute()
        || !output
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(mode.extension()))
    {
        return Err(format!("请使用扩展名 .{} 的保存路径", mode.extension()));
    }
    match fs::symlink_metadata(output) {
        Ok(_) => return Err("同名文件已存在，请选择其他文件名".into()),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err("无法访问合并保存位置".into()),
    }
    if inputs.iter().any(|path| {
        !path.is_absolute()
            || !fs::symlink_metadata(path).is_ok_and(|info| info.is_file() && info.len() > 0)
    }) {
        return Err("历史成品已移走、为空或不是普通视频文件".into());
    }

    let work = tempfile::Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(parent)
        .map_err(|_| "无法准备合并暂存目录")?;
    let work = work.path();
    let mut media = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        let inspected = probe(input, ffprobe, cancel)
            .await
            .map_err(|error| segment_error(index, error))?;
        inspected
            .video()
            .map_err(|error| segment_error(index, error))?;
        media.push(inspected);
    }

    let durations = match mode {
        MergeMode::Copy => {
            let mut durations = Vec::new();
            for (index, (input, item)) in inputs.iter().zip(&media).enumerate() {
                let incompatible = || {
                    format!(
                        "第 {} 段的轨道、编码参数或时间基不兼容。{COPY_ADVICE}",
                        index + 1
                    )
                };
                let duration = item.format.duration().ok_or_else(incompatible)?;
                if item.streams.len() != media[0].streams.len()
                    || !item
                        .streams
                        .iter()
                        .zip(&media[0].streams)
                        .all(|(stream, reference)| {
                            stream.can_copy_to_mkv() && stream.same_copy_configuration(reference)
                        })
                {
                    return Err(incompatible());
                }
                let preroll = inspect_start(input, item, ffprobe, cancel)
                    .await
                    .map_err(|error| segment_error(index, error))?;
                if let Some(previous) = durations.last_mut() {
                    // The next clip can have decode packets before its start, such as AAC priming.
                    *previous += preroll;
                }
                durations.push(duration);
                stage_input(input, &work.join(part_name(index)), cancel)
                    .await
                    .map_err(|error| segment_error(index, error))?;
            }
            durations
        }
        MergeMode::Compatible => {
            let size = canvas(media[0].video()?)?;
            let mut durations = Vec::new();
            for (index, (input, item)) in inputs.iter().zip(&media).enumerate() {
                if item.video()?.is_hdr() {
                    return Err(format!(
                        "第 {} 段是 HDR 视频。兼容合并仅处理 SDR，请选择参数一致的直接合并。",
                        index + 1
                    ));
                }
                let duration = normalize(
                    input,
                    item,
                    size,
                    &work.join(part_name(index)),
                    ffmpeg,
                    ffprobe,
                    cancel,
                )
                .await
                .map_err(|error| segment_error(index, error))?;
                durations.push(duration);
            }
            durations
        }
    };

    let draft = tempfile::NamedTempFile::new_in(work).map_err(|_| "无法准备合并成品")?;
    concatenate(work, &durations, mode, draft.path(), ffmpeg, cancel).await?;
    let finished = probe(draft.path(), ffprobe, cancel).await?;
    validate_output(
        &finished,
        &media[0],
        mode,
        durations.iter().sum(),
        inputs.len(),
    )?;
    draft.as_file().sync_all().map_err(|_| "无法同步合并成品")?;
    check_cancel(cancel)?;
    draft.persist_noclobber(output).map_err(|error| {
        if error.error.kind() == ErrorKind::AlreadyExists {
            "同名文件已存在，请选择其他文件名"
        } else {
            "无法保存合并成品，请检查目标目录权限和磁盘空间"
        }
    })?;
    Ok(())
}

fn valid_time_base(value: &str) -> bool {
    let Some((num, den)) = value.split_once('/') else {
        return false;
    };
    [num, den]
        .into_iter()
        .all(|part| part.parse::<u64>().is_ok_and(|value| value > 0))
}

fn part_name(index: usize) -> String {
    format!("part-{index:03}")
}

fn canvas(stream: &Stream) -> Result<(u32, u32), String> {
    let mut width = stream
        .width
        .filter(|value| *value > 0)
        .ok_or("无法确认首段视频的尺寸")? as f64;
    let mut height = stream
        .height
        .filter(|value| *value > 0)
        .ok_or("无法确认首段视频的尺寸")? as f64;
    if let Some((num, den)) = stream
        .sample_aspect_ratio
        .as_deref()
        .and_then(|value| value.split_once(':'))
    {
        if let (Ok(num), Ok(den)) = (num.parse::<u32>(), den.parse::<u32>()) {
            if num > 0 && den > 0 {
                width *= f64::from(num) / f64::from(den);
            }
        }
    }
    let rotation = stream
        .side_data_list
        .iter()
        .find_map(|side| side.get("rotation").and_then(Value::as_i64));
    if rotation.is_some_and(|value| value.rem_euclid(180) == 90) {
        std::mem::swap(&mut width, &mut height);
    }
    let (max_width, max_height) = if width >= height {
        (1920.0, 1080.0)
    } else {
        (1080.0, 1920.0)
    };
    let scale = 1.0_f64.min(max_width / width).min(max_height / height);
    let even = |value: f64| ((value * scale / 2.0).floor() as u32).max(1) * 2;
    Ok((even(width), even(height)))
}

async fn stage_input(
    input: &Path,
    target: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    if fs::hard_link(input, target).is_ok() {
        return Ok(());
    }
    let copy = async {
        let mut input = tokio::fs::File::open(input).await?;
        let mut output = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .await?;
        tokio::io::copy(&mut input, &mut output).await?;
        output.flush().await
    };
    tokio::select! {
        biased;
        _ = cancel.changed() => Err(CANCELLED.into()),
        result = copy => result.map_err(|_| "无法暂存成品，可能需要更多磁盘空间".into()),
    }
}

async fn normalize(
    source: &Path,
    media: &Media,
    (width, height): (u32, u32),
    output: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<f64, String> {
    let video = media.video()?;
    let video_only = output.with_extension("video.mp4");
    let mut command = ffmpeg_require_streams_command(ffmpeg, true);
    local_input(&mut command, source);
    let filter = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1:out_color_matrix=bt709:out_range=tv,pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps=30:start_time=0,format=yuv420p"
    );
    command
        .args([
            "-map",
            &format!("0:{}", video.index),
            "-vf",
            &filter,
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "18",
            "-threads:v",
            "2",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-f",
            "mp4",
        ])
        .arg(&video_only);
    run(command, cancel, "无法转换视频为统一格式").await?;

    // Measure the primary video before adding PCM or silence. A padded audio stream
    // can outlive the encoded video when multiple FFmpeg streams buffer independently.
    let normalized_video = probe(&video_only, ffprobe, cancel).await?;
    let duration = normalized_video
        .stream_end(normalized_video.video()?)
        .ok_or("无法确认转换后的视频时长")?;
    let changed = if let Some(expected) = media.stream_end(video) {
        (duration - expected).abs() > COMPATIBLE_TOLERANCE
    } else {
        media
            .format
            .duration()
            .is_some_and(|expected| duration - expected > COMPATIBLE_TOLERANCE)
    };
    if changed || !normalized_video.matches_timeline(duration) {
        return Err("转换后的视频时长与原片段不符".into());
    }

    let bound = format!("{duration:.6}");
    let mut command = ffmpeg_require_streams_command(ffmpeg, true);
    local_input(&mut command, &video_only);
    let audio = match media.audio() {
        Some(stream) => {
            local_input(&mut command, source);
            format!("1:{}", stream.index)
        }
        None => {
            let silence = format!("anullsrc=channel_layout=stereo:sample_rate=48000:d={bound}");
            command.args(["-f", "lavfi", "-i", &silence]);
            "1:a:0".into()
        }
    };
    let audio_filter =
        format!("aresample=48000:async=1:first_pts=0,apad=whole_dur={bound},atrim=end={bound}");
    command
        .args([
            "-map",
            "0:v:0",
            "-map",
            &audio,
            "-c:v",
            "copy",
            "-af",
            &audio_filter,
            "-t",
            &bound,
            "-map_metadata",
            "-1",
            "-map_chapters",
            "-1",
            "-c:a",
            "pcm_s16le",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-f",
            "matroska",
        ])
        .arg(output);
    run(command, cancel, "无法统一片段音轨的时长").await?;
    let segment = probe(output, ffprobe, cancel).await?;
    if !segment.matches_timeline(duration) {
        return Err("标准化片段的视频或音轨时长不符".into());
    }
    fs::remove_file(video_only).map_err(|_| "无法清理视频转换暂存文件")?;
    Ok(duration)
}

pub(super) fn local_input(command: &mut Command, source: &Path) {
    local_input_with_formats(command, source, DIRECT_DEMUXERS);
}

pub(super) fn map_audio_for_playback(
    command: &mut Command,
    tracks: &[OutputTrack],
    preferred_audio: Option<usize>,
) -> Result<(), String> {
    let Some(preferred_audio) = preferred_audio else {
        command.args(["-map", "0:a?"]);
        return Ok(());
    };
    let audio: Vec<_> = tracks.iter().filter(|track| track.kind == "audio").collect();
    let preferred = audio.get(preferred_audio).ok_or("找不到用于转写的音轨。")?;
    command.args([
        "-map",
        &format!("0:{}", preferred.index),
        "-disposition:a:0",
        "+default",
    ]);
    for (index, track) in audio
        .iter()
        .filter(|track| track.index != preferred.index)
        .enumerate()
    {
        command.args([
            "-map",
            &format!("0:{}", track.index),
            &format!("-disposition:a:{}", index + 1),
            "-default",
        ]);
    }
    Ok(())
}

pub(super) fn check_default_playback_audio(
    output: &OutputMedia,
    source_audio_count: usize,
) -> Result<(), String> {
    let mut audio = output.tracks.iter().filter(|track| track.kind == "audio");
    if audio.clone().count() != source_audio_count
        || !audio.next().is_some_and(|track| track.default)
        || audio.any(|track| track.default)
    {
        return Err("带字幕的视频未能将所选音轨设为默认，保存已停止。".into());
    }
    Ok(())
}

pub(super) fn local_input_with_formats(command: &mut Command, source: &Path, formats: &str) {
    command
        .args([
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            formats,
            "-i",
        ])
        .arg(source);
}

async fn concatenate(
    work: &Path,
    durations: &[f64],
    mode: MergeMode,
    output: &Path,
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut manifest = String::from("ffconcat version 1.0\n");
    for (index, duration) in durations.iter().enumerate() {
        manifest.push_str(&format!("file {}\n", part_name(index)));
        manifest.push_str(&format!("duration {duration:.6}\n"));
    }
    let playlist = work.join("input.ffconcat");
    fs::write(&playlist, manifest).map_err(|_| "无法写入合并顺序")?;
    let mut command = ffmpeg_require_streams_command(ffmpeg, true);
    command
        .args([
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            CONCAT_DEMUXERS,
            "-safe",
            "1",
            "-auto_convert",
            "0",
            "-f",
            "concat",
            "-i",
        ])
        .arg(playlist);
    command.args(["-map", "0", "-map_metadata", "-1", "-map_chapters", "-1"]);
    match mode {
        MergeMode::Copy => command.args(["-c", "copy", "-f", "matroska"]),
        MergeMode::Compatible => command.args([
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ]),
    };
    command.arg(output);
    let context = match mode {
        MergeMode::Copy => "无法直接合并这些轨道。请选择兼容合并",
        MergeMode::Compatible => "无法保存兼容 MP4 合并成品",
    };
    let result = run(command, cancel, context).await?;
    let warnings = String::from_utf8_lossy(&result.stderr).to_ascii_lowercase();
    if warnings.contains("non-monoton")
        || warnings.contains("timestamps are unset")
        || warnings.contains("out of order")
    {
        return Err(match mode {
            MergeMode::Copy => format!("合并时发现时间戳异常。{COPY_ADVICE}"),
            MergeMode::Compatible => "标准化后仍发现时间戳异常，请检查来源视频。".into(),
        });
    }
    Ok(())
}

fn validate_output(
    finished: &Media,
    first: &Media,
    mode: MergeMode,
    expected_duration: f64,
    count: usize,
) -> Result<(), String> {
    let valid = match mode {
        MergeMode::Copy => {
            finished
                .format
                .format_name
                .split(',')
                .any(|name| name == "matroska")
                && finished.streams.len() == first.streams.len()
                && finished
                    .streams
                    .iter()
                    .zip(&first.streams)
                    .all(|(output, input)| {
                        output.codec_type == input.codec_type
                            && output.codec_name == input.codec_name
                    })
                && finished.format.duration().is_some_and(|duration| {
                    (duration - expected_duration).abs() <= 0.15 * count as f64
                })
        }
        MergeMode::Compatible => {
            finished
                .format
                .format_name
                .split(',')
                .any(|name| name == "mp4")
                && matches!(&finished.streams[..], [video, audio]
                    if video.real_video() && video.codec_name.as_deref() == Some("h264")
                        && audio.codec_type == "audio" && audio.codec_name.as_deref() == Some("aac"))
                && finished.matches_timeline(expected_duration)
        }
    };
    if !valid {
        return Err("合并成品的轨道或时长校验失败".into());
    }
    Ok(())
}

#[derive(Deserialize)]
struct PacketList {
    packets: Vec<Packet>,
}

#[derive(Deserialize)]
struct Packet {
    stream_index: usize,
    flags: String,
    dts_time: Option<String>,
    pts_time: Option<String>,
}

async fn inspect_start(
    source: &Path,
    media: &Media,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<f64, String> {
    let mut command = probe_command(ffprobe, DIRECT_DEMUXERS);
    command
        .args([
            "-read_intervals",
            "%+#256",
            "-show_packets",
            "-show_entries",
            "packet=stream_index,flags,dts_time,pts_time",
        ])
        .arg(source);
    let result = run(command, cancel, "无法检查视频起始关键帧").await?;
    let packets: PacketList =
        serde_json::from_slice(&result.stdout).map_err(|_| "无法读取起始关键帧信息")?;
    let start = seconds(media.format.start_time.as_deref()).unwrap_or_default();
    let mut preroll = 0.0_f64;
    for stream in media
        .streams
        .iter()
        .filter(|stream| stream.real_video() || stream.codec_type == "audio")
    {
        let first = packets
            .packets
            .iter()
            .find(|packet| packet.stream_index == stream.index);
        if stream.real_video() && !first.is_some_and(|packet| packet.flags.contains('K')) {
            return Err(format!("视频开头缺少可独立解码的关键帧。{COPY_ADVICE}"));
        }
        let time = first
            .and_then(|packet| {
                seconds(packet.dts_time.as_deref()).or_else(|| seconds(packet.pts_time.as_deref()))
            })
            .ok_or_else(|| format!("轨道开头缺少可核对的时间戳。{COPY_ADVICE}"))?;
        preroll = preroll.max(start - time);
    }
    Ok(preroll)
}

fn seconds(value: Option<&str>) -> Option<f64> {
    value?.parse().ok().filter(|value: &f64| value.is_finite())
}

fn clock_seconds(value: &str) -> Option<f64> {
    let (hours, tail) = value.split_once(':')?;
    let (minutes, seconds_value) = tail.split_once(':')?;
    let hours = hours.parse::<u32>().ok()?;
    let minutes = minutes.parse::<u32>().ok()?;
    let seconds_value = seconds(Some(seconds_value))?;
    if minutes >= 60 || !(0.0..60.0).contains(&seconds_value) {
        return None;
    }
    Some(f64::from(hours) * 3600.0 + f64::from(minutes) * 60.0 + seconds_value)
}

const PROBE_FIELDS: &str = concat!(
    "stream=index,codec_type,codec_name,codec_tag_string,time_base,r_frame_rate,profile,level,",
    "width,height,pix_fmt,sample_aspect_ratio,field_order,color_range,color_space,color_transfer,",
    "color_primaries,chroma_location,has_b_frames,sample_fmt,sample_rate,channels,channel_layout,",
    "bits_per_sample,bits_per_raw_sample,extradata_hash,start_time,duration:stream_tags=language,DURATION:",
    "stream_disposition:stream_side_data=side_data_type,rotation,displaymatrix:format=format_name,duration,start_time",
);

async fn probe(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Media, String> {
    let mut command = probe_command(ffprobe, DIRECT_DEMUXERS);
    command
        .args([
            "-show_streams",
            "-show_format",
            "-show_data_hash",
            "sha256",
            "-show_entries",
            PROBE_FIELDS,
        ])
        .arg(path);
    let result = run(command, cancel, "无法识别为可读取的本地视频").await?;
    serde_json::from_slice(&result.stdout).map_err(|_| "无法读取视频轨道信息".into())
}

#[derive(Serialize)]
pub(crate) struct OutputMedia {
    pub(crate) duration: Option<f64>,
    pub(crate) tracks: Vec<OutputTrack>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) chapters: Vec<crate::model::Chapter>,
    #[serde(skip_serializing_if = "MediaTags::is_empty")]
    tags: MediaTags,
    #[serde(rename = "canEditTags", skip_serializing_if = "std::ops::Not::not")]
    can_edit_tags: bool,
    #[serde(rename = "embeddedSource", skip_serializing_if = "std::ops::Not::not")]
    embedded_source: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputTrack {
    pub(crate) index: usize,
    pub(crate) kind: &'static str,
    pub(crate) codec: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    average_fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) dynamic_range: Option<&'static str>,
    pub(crate) channels: Option<u64>,
    pub(crate) language: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) subtitle_export: Option<crate::subtitle_export::Support>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audio_extension: Option<&'static str>,
}

pub(super) fn output_demuxers() -> String {
    format!("{DIRECT_DEMUXERS},aac,ac3,eac3,aiff,flac,mp3,wav")
}

pub(crate) async fn inspect_output(path: &Path, ffprobe: &Path) -> Result<OutputMedia, String> {
    let (_active, mut cancel) = watch::channel(false);
    inspect_output_fields(path, ffprobe, &mut cancel, true).await
}

pub(crate) async fn inspect_output_cancellable(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<OutputMedia, String> {
    inspect_output_fields(path, ffprobe, cancel, false).await
}

pub(crate) async fn has_readable_audio(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let media = probe_output(path, ffprobe, cancel, false).await?;
    Ok(media.streams.iter().any(|stream| {
        stream.codec_type == "audio"
            && stream.codec_name.is_some()
            && stream
                .parameters
                .get("channels")
                .and_then(Value::as_u64)
                .is_some_and(|count| count > 0)
    }))
}

async fn inspect_output_fields(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
    include_chapters: bool,
) -> Result<OutputMedia, String> {
    let media = probe_output(path, ffprobe, cancel, include_chapters).await?;
    let tags = media.file_tags();
    let embedded_source = embedded_source::attachment(&media).is_some();
    let can_edit_tags =
        tag_copy::Container::for_path(path).is_some_and(|container| container.accepts(&media));
    let tracks = media
        .streams
        .into_iter()
        .filter_map(|stream| {
            let kind = match stream.codec_type.as_str() {
                "video" if stream.real_video() => "video",
                "audio" => "audio",
                "subtitle" => "subtitle",
                _ => return None,
            };
            let tag = |name: &str| {
                stream
                    .tags
                    .get(name)
                    .map(|tag| tag.chars().take(160).collect())
            };
            let subtitle_export = if kind == "subtitle" {
                stream
                    .codec_name
                    .as_deref()
                    .and_then(crate::subtitle_export::support)
            } else {
                None
            };
            let audio_extension = (kind == "audio").then(|| {
                crate::pack_audio::Encoding::original_extension(stream.codec_name.as_deref())
            });
            let title = tag("title").or_else(|| {
                (kind == "subtitle")
                    .then(|| tag("handler_name"))
                    .flatten()
                    .filter(|name| name != "SubtitleHandler")
            });
            let average_fps = (kind == "video")
                .then(|| {
                    let (numerator, denominator) = stream
                        .parameters
                        .get("avg_frame_rate")?
                        .as_str()?
                        .split_once('/')?;
                    let fps = numerator.parse::<u64>().ok()? as f64
                        / denominator.parse::<u64>().ok()? as f64;
                    (fps.is_finite() && fps > 0.0).then_some(fps)
                })
                .flatten();
            let dynamic_range = if kind == "video" {
                match stream.color_transfer.as_deref() {
                    Some("smpte2084") => Some("HDR · PQ"),
                    Some("arib-std-b67") => Some("HDR · HLG"),
                    Some(
                        "bt709" | "smpte170m" | "smpte240m" | "iec61966-2-1" | "bt2020-10"
                        | "bt2020-12",
                    ) => Some("SDR"),
                    _ => None,
                }
            } else {
                None
            };
            Some(OutputTrack {
                index: stream.index,
                kind,
                codec: stream.codec_name,
                width: stream.width,
                height: stream.height,
                average_fps,
                dynamic_range,
                channels: stream.parameters.get("channels").and_then(Value::as_u64),
                language: tag("language").filter(|language: &String| language != "und"),
                title,
                default: stream.disposition.get("default").copied() == Some(1),
                subtitle_export,
                audio_extension,
            })
        })
        .collect::<Vec<_>>();
    if tracks.is_empty() {
        return Err("未识别到可查看的音视频轨道。".into());
    }
    let mut chapters: Vec<_> = media
        .chapters
        .into_iter()
        .filter_map(ProbeChapter::chapter)
        .take(crate::chapter_export::LIMIT)
        .collect();
    chapters.sort_by(|left, right| left.start.total_cmp(&right.start));
    Ok(OutputMedia {
        duration: media.format.duration(),
        tracks,
        chapters,
        tags,
        can_edit_tags,
        embedded_source,
    })
}

async fn probe_output(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
    include_chapters: bool,
) -> Result<Media, String> {
    const FIELDS: &str = concat!(
        "stream=index,codec_type,codec_name,codec_tag_string,width,height,channels,avg_frame_rate,color_transfer,extradata_size:",
        "stream_tags=language,title,handler_name,artist,album,album_artist,albumartist,genre,date,year,track,tracknumber,filename,mimetype:",
        "stream_disposition:format=format_name,duration:",
        "format_tags=title,artist,album,album_artist,albumartist,genre,date,year,track,tracknumber",
    );
    let fields = if include_chapters {
        format!("{FIELDS}:chapter=start_time,end_time:chapter_tags=title")
    } else {
        FIELDS.into()
    };
    let mut command = probe_command(ffprobe, &output_demuxers());
    command.args(["-show_entries", &fields]).arg(path);
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        run(command, cancel, "无法读取成品的音视频轨道。"),
    )
    .await
    .map_err(|_| "读取成品规格超时，请重试。")??;
    serde_json::from_slice(&result.stdout).map_err(|_| "无法读取成品轨道信息。".into())
}

impl Media {
    fn file_tags(&self) -> MediaTags {
        let stream_tags = (self.format.format_name == "ogg")
            .then(|| {
                self.streams
                    .iter()
                    .find(|stream| stream.codec_type == "audio")
            })
            .flatten()
            .map(|stream| &stream.tags);
        let tag = |keys: &[&str]| {
            [&self.format.tags]
                .into_iter()
                .chain(stream_tags)
                .find_map(|tags| {
                    keys.iter().find_map(|key| {
                        tags.iter()
                            .find(|(name, _)| name.eq_ignore_ascii_case(key))
                            .map(|(_, value)| value.trim())
                            .filter(|value| !value.is_empty())
                    })
                })
                .map(|value| value.chars().take(512).collect())
        };
        MediaTags {
            title: tag(&["title"]),
            artist: tag(&["artist"]),
            album: tag(&["album"]),
            album_artist: tag(&["album_artist", "albumartist"]),
            genre: tag(&["genre"]),
            date: tag(&["date", "year"]),
            track: tag(&["track", "tracknumber"]),
        }
    }
}

pub(crate) async fn write_subtitle_tracks(
    input: &Path,
    work: &Path,
    outputs: &[crate::subtitle_export::Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    write_subtitle_tracks_with_limit(input, work, outputs, ffmpeg, cancel, None).await
}

pub(crate) async fn write_subtitle_tracks_with_limit(
    input: &Path,
    work: &Path,
    outputs: &[crate::subtitle_export::Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
    byte_limit: Option<usize>,
) -> Result<(), String> {
    let mut command = ffmpeg_require_streams_command(ffmpeg, false);
    command.args(["-copyts", "-start_at_zero"]);
    local_input(&mut command, input);
    for track in outputs {
        if let Some(limit) = byte_limit {
            command.args(["-fs", &limit.to_string()]);
        }
        command
            .args(["-map", &format!("0:{}", track.index)])
            .args([
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-c:s",
                track.encoder,
                "-f",
                track.muxer,
            ])
            .arg(work.join(&track.name));
    }
    run(
        command,
        cancel,
        "无法导出所选字幕。请确认轨道包含字幕内容，或尝试逐条导出。",
    )
    .await
    .map(|_| ())
}

pub(crate) async fn write_audio_tracks(
    input: &Path,
    work: &Path,
    outputs: &[crate::audio_export::Output],
    range: Option<crate::clips::ClipRange>,
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut command = ffmpeg_require_streams_command(ffmpeg, false);
    let copy_cut = range.filter(|_| {
        outputs
            .first()
            .is_some_and(|track| track.encoding.copies_packets())
    });
    audio_input(&mut command, input, range.filter(|_| copy_cut.is_none()));
    for track in outputs {
        if let Some(range) = copy_cut {
            command.args([
                "-ss",
                &range.start.to_string(),
                "-t",
                &(range.end - range.start).to_string(),
            ]);
        }
        if let Some(loudness) = track.loudness {
            let stereo = track.encoding.mixes_to_stereo(track.channels);
            let filter =
                measure_audio_filter(input, track.index, stereo, loudness, range, ffmpeg, cancel)
                    .await?;
            command.args(["-af", &filter]);
            crate::audio_loudness::clear_playback_gain(&mut command);
        }
        track.encoding.apply(
            &mut command,
            track.index,
            track.channels,
            &work.join(&track.name),
        );
    }
    run(
        command,
        cancel,
        "无法按所选格式导出音轨。可尝试选择原始音轨、WAV 或较低的码率。",
    )
    .await
    .map(|_| ())
}

pub(crate) async fn measure_audio_filter(
    input: &Path,
    index: usize,
    stereo: bool,
    target: crate::audio_loudness::Target,
    range: Option<crate::clips::ClipRange>,
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<String, String> {
    let mut measure = ffmpeg_command(ffmpeg, false);
    measure.args(["-loglevel", "info", "-nostats"]);
    audio_input(&mut measure, input, range);
    measure.args([
        "-map",
        &format!("0:{index}"),
        "-af",
        &target.measure(stereo),
        "-f",
        "null",
        "-",
    ]);
    let measured = run(measure, cancel, "无法测量所选音轨的响度。").await?;
    target.apply(&measured.stderr, stereo)
}

fn audio_input(command: &mut Command, input: &Path, range: Option<crate::clips::ClipRange>) {
    if let Some(range) = range {
        command.args([
            "-ss",
            &range.start.to_string(),
            "-t",
            &(range.end - range.start).to_string(),
        ]);
    }
    local_input_with_formats(command, input, &output_demuxers());
}

pub(crate) async fn verify_paired_audio_video(
    path: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    const TOLERANCE: f64 = 0.5;
    let media = probe(path, ffprobe, cancel).await?;
    let matching = media
        .streams
        .iter()
        .find(|stream| stream.real_video())
        .zip(media.audio())
        .is_some_and(|(video, audio)| {
            let start = |stream: &Stream| seconds(stream.start_time.as_deref()).unwrap_or_default();
            (start(video) - start(audio)).abs() <= TOLERANCE
                && media
                    .stream_end(video)
                    .zip(media.stream_end(audio))
                    .is_some_and(|(video, audio)| (video - audio).abs() <= TOLERANCE)
        });
    if !matching {
        return Err(
            "该 HLS 分段的视频和音频时间范围无法对齐。可尝试仅下载音频或保存整条媒体。".into(),
        );
    }
    Ok(())
}

pub(super) fn probe_command(ffprobe: &Path, demuxers: &str) -> Command {
    let mut command = tool(ffprobe);
    command.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        demuxers,
        "-of",
        "json",
    ]);
    command
}

pub(super) fn ffmpeg_command(ffmpeg: &Path, overwrite: bool) -> Command {
    let mut command = tool(ffmpeg);
    command.args([
        "-hide_banner",
        "-nostdin",
        "-loglevel",
        "warning",
        if overwrite { "-y" } else { "-n" },
        "-xerror",
    ]);
    command
}

pub(super) fn ffmpeg_render_command(ffmpeg: &Path) -> Command {
    let mut command = ffmpeg_command(ffmpeg, true);
    command.args(["-nostats", "-progress", "pipe:1"]);
    command
}

fn ffmpeg_require_streams_command(ffmpeg: &Path, overwrite: bool) -> Command {
    let mut command = ffmpeg_command(ffmpeg, overwrite);
    command.args(["-abort_on", "empty_output_stream"]);
    command
}

fn tool(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}

pub(super) struct ToolOutput {
    pub(super) stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub(super) async fn run(
    command: Command,
    cancel: &mut watch::Receiver<bool>,
    error: &str,
) -> Result<ToolOutput, String> {
    run_child(command, cancel, error, None).await
}

pub(super) async fn run_render(
    command: Command,
    cancel: &mut watch::Receiver<bool>,
    error: &str,
    duration: Option<f64>,
    report: &(dyn Fn(Option<u8>) + Sync),
) -> Result<(), String> {
    check_cancel(cancel)?;
    let duration = duration.filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    report(duration.map(|_| 0));
    run_child(
        command,
        cancel,
        error,
        Some(RenderProgress { duration, report }),
    )
    .await
    .map(|_| ())
}

struct RenderProgress<'a> {
    duration: Option<f64>,
    report: &'a (dyn Fn(Option<u8>) + Sync),
}

impl RenderProgress<'_> {
    async fn read(self, stdout: impl AsyncRead + Unpin) -> Result<(), &'static str> {
        let mut lines = BufReader::new(stdout).lines();
        let mut last_percent = 0;
        while let Some(line) = lines
            .next_line()
            .await
            .map_err(|_| "无法读取视频压制进度")?
        {
            let Some(duration) = self.duration else {
                continue;
            };
            let Some(micros) = line
                .strip_prefix("out_time_us=")
                .and_then(|value| value.parse::<u64>().ok())
            else {
                continue;
            };
            let elapsed_seconds = micros as f64 / 1_000_000.0;
            let percent = (100.0 * (elapsed_seconds / duration)).min(99.0) as u8;
            if percent > last_percent {
                (self.report)(Some(percent));
                last_percent = percent;
            }
        }
        Ok(())
    }
}

async fn run_child(
    mut command: Command,
    cancel: &mut watch::Receiver<bool>,
    error: &str,
    render: Option<RenderProgress<'_>>,
) -> Result<ToolOutput, String> {
    check_cancel(cancel)?;
    let mut child = command
        .stdout(Stdio::piped())
        // Repeated font warnings can exceed the diagnostic limit during rendering.
        .stderr(if render.is_none() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|_| "无法启动媒体组件")?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take();
    let execute = async {
        tokio::try_join!(
            async { child.wait().await.map_err(|_| "无法读取媒体组件运行结果") },
            async {
                if let Some(render) = render {
                    render.read(stdout).await?;
                    Ok(Vec::new())
                } else {
                    bounded(stdout, PROBE_LIMIT).await
                }
            },
            async {
                match stderr {
                    Some(stderr) => bounded(stderr, LOG_LIMIT).await,
                    None => Ok(Vec::new()),
                }
            },
        )
    };
    let result = tokio::select! {
        biased;
        _ = cancel.changed() => {
            let _ = child.kill().await;
            return Err(CANCELLED.into());
        }
        result = execute => result,
    };
    let (status, stdout, stderr) = match result {
        Ok(output) => output,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error.into());
        }
    };
    check_cancel(cancel)?;
    if !status.success() {
        return Err(error.into());
    }
    Ok(ToolOutput { stdout, stderr })
}

async fn bounded(reader: impl AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>, &'static str> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "无法读取媒体组件运行结果")?;
    if bytes.len() as u64 > limit {
        return Err("媒体组件返回的合并信息超出限制");
    }
    Ok(bytes)
}

pub(super) fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn segment_error(index: usize, error: String) -> String {
    if error == CANCELLED {
        error
    } else {
        format!("第 {} 段。{error}", index + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{process, time::Duration};

    fn executable(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("bundled media resources"))
            .join("tools")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and tests/run_media_smoke.py"]
    fn file_render_survives_verbose_ffmpeg_diagnostics() {
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let output = work.path().join("render.mp4");
            let ffmpeg = executable("ffmpeg");
            let render = |with_progress| {
                let mut command = if with_progress {
                    ffmpeg_render_command(&ffmpeg)
                } else {
                    ffmpeg_command(&ffmpeg, true)
                };
                command
                    .args([
                        "-loglevel",
                        "info",
                        "-stats_period",
                        "0.1",
                        "-f",
                        "lavfi",
                        "-readrate",
                        "2",
                        "-i",
                        "color=black:size=32x32:rate=120:duration=4",
                        "-vf",
                        "showinfo",
                        "-c:v",
                        "libx264",
                    ])
                    .arg(&output);
                command
            };
            let (_stop, mut cancel) = watch::channel(false);
            assert_eq!(
                run(render(false), &mut cancel, "render failed")
                    .await
                    .err()
                    .as_deref(),
                Some("媒体组件返回的合并信息超出限制"),
            );
            let reports = std::sync::Mutex::new(Vec::new());
            run_render(
                render(true),
                &mut cancel,
                "render failed",
                Some(4.0),
                &|percent| {
                    reports.lock().unwrap().push(percent);
                },
            )
            .await
            .unwrap();
            let reports = reports.into_inner().unwrap();
            assert_eq!(reports.first(), Some(&Some(0)));
            assert_eq!(reports.last(), Some(&Some(99)));
            assert!(reports.windows(2).all(|pair| pair[0] < pair[1]));
            assert!(reports
                .iter()
                .flatten()
                .any(|percent| (1..99).contains(percent)));
            let media = inspect_output(&output, &executable("ffprobe"))
                .await
                .unwrap();
            assert!(media.tracks.iter().any(|track| track.kind == "video"));
        });
    }

    fn command_output(tool: &Path, command: impl FnOnce(&mut process::Command)) -> Vec<u8> {
        let mut process = process::Command::new(tool);
        command(&mut process);
        let output = process.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn fixture(
        ffmpeg: &Path,
        path: &Path,
        color: &str,
        size: &str,
        pitch: Option<u32>,
        subtitle: Option<&Path>,
    ) {
        command_output(ffmpeg, |command| {
            command
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                ])
                .arg(format!(
                    "color=color={color}:size={size}:rate=25:duration=0.8"
                ));
            if let Some(pitch) = pitch {
                command.args(["-f", "lavfi", "-i"]).arg(format!(
                    "sine=frequency={pitch}:sample_rate=44100:duration=0.8"
                ));
            }
            if let Some(subtitle) = subtitle {
                command.arg("-i").arg(subtitle).args(["-c:s", "srt"]);
            }
            command
                .args([
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-tune",
                    "zerolatency",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "96k",
                ])
                .arg(path);
        });
    }

    fn packet_hashes(ffprobe: &Path, path: &Path, streams: &str) -> Vec<String> {
        let output = command_output(ffprobe, |command| {
            command
                .args([
                    "-v",
                    "error",
                    "-show_packets",
                    "-select_streams",
                    streams,
                    "-show_data_hash",
                    "sha256",
                    "-show_entries",
                    "packet=data_hash",
                    "-of",
                    "json",
                ])
                .arg(path);
        });
        let parsed: Value = serde_json::from_slice(&output).unwrap();
        parsed["packets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|packet| packet["data_hash"].as_str().unwrap().to_owned())
            .collect()
    }

    fn pixel(ffmpeg: &Path, path: &Path, offset: &str, position: &str) -> [u8; 3] {
        let bytes = command_output(ffmpeg, |command| {
            command
                .args(["-v", "error", "-ss", offset, "-i"])
                .arg(path)
                .args([
                    "-map",
                    "0:v:0",
                    "-frames:v",
                    "1",
                    "-vf",
                    &format!("crop=2:2:{position}"),
                    "-pix_fmt",
                    "rgb24",
                    "-f",
                    "rawvideo",
                    "pipe:1",
                ]);
        });
        bytes[0..3].try_into().unwrap()
    }

    fn loudest_sample(ffmpeg: &Path, path: &Path, offset: &str) -> i16 {
        let bytes = command_output(ffmpeg, |command| {
            command
                .args(["-v", "error", "-ss", offset, "-i"])
                .arg(path)
                .args(["-map", "0:a:0", "-t", "0.1", "-f", "s16le", "pipe:1"]);
        });
        bytes
            .chunks_exact(2)
            .map(|sample| i16::from_le_bytes(sample.try_into().unwrap()).saturating_abs())
            .max()
            .unwrap()
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn history_merge_copy_keeps_packet_order_and_rejects_unsafe_formats() {
        tauri::async_runtime::block_on(async {
            let ffmpeg = executable("ffmpeg");
            let ffprobe = executable("ffprobe");
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path();
            let red = root.join("一段 'red'.mkv");
            let blue = root.join("二段 blue.mkv");
            let mismatched = root.join("different.mkv");
            let subtitle = root.join("source.srt");
            let output = root.join("merged.mkv");
            let rejected = root.join("rejected.mkv");
            fs::write(&subtitle, "1\n00:00:00,100 --> 00:00:00,450\n时间轴测试\n").unwrap();
            fixture(&ffmpeg, &red, "red", "96x64", Some(300), Some(&subtitle));
            fixture(&ffmpeg, &blue, "blue", "96x64", Some(600), Some(&subtitle));
            fixture(
                &ffmpeg,
                &mismatched,
                "green",
                "128x72",
                Some(400),
                Some(&subtitle),
            );
            let red_digest = Sha256::digest(fs::read(&red).unwrap());
            let blue_digest = Sha256::digest(fs::read(&blue).unwrap());
            let (_sender, mut cancel) = watch::channel(false);

            merge(
                &[blue.clone(), red.clone()],
                &output,
                MergeMode::Copy,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            for stream in ["v:0", "a:0", "s:0"] {
                let mut expected = packet_hashes(&ffprobe, &blue, stream);
                expected.extend(packet_hashes(&ffprobe, &red, stream));
                assert!(!expected.is_empty());
                assert_eq!(packet_hashes(&ffprobe, &output, stream), expected);
            }
            assert!(pixel(&ffmpeg, &output, "0.25", "30:30")[2] > 200);
            assert!(pixel(&ffmpeg, &output, "1.05", "30:30")[0] > 200);

            let mp4_track_timescales = [
                ("one.mp4", &red, "12800"),
                ("two.mp4", &blue, "12800"),
                ("different-time-base.mp4", &blue, "90000"),
            ]
            .map(|(name, source, time_base)| {
                let path = root.join(name);
                command_output(&ffmpeg, |command| {
                    command
                        .args(["-v", "error", "-i"])
                        .arg(source)
                        .args([
                            "-map",
                            "0:v",
                            "-map",
                            "0:a",
                            "-c",
                            "copy",
                            "-video_track_timescale",
                            time_base,
                        ])
                        .arg(&path);
                });
                path
            });
            let combined_mp4 = root.join("from-mp4.mkv");
            merge(
                &mp4_track_timescales[..2],
                &combined_mp4,
                MergeMode::Copy,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            for stream in ["v:0", "a:0"] {
                let mut expected = packet_hashes(&ffprobe, &mp4_track_timescales[0], stream);
                expected.extend(packet_hashes(&ffprobe, &mp4_track_timescales[1], stream));
                assert_eq!(packet_hashes(&ffprobe, &combined_mp4, stream), expected);
            }
            let error = merge(
                &mp4_track_timescales[1..],
                &rejected,
                MergeMode::Copy,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap_err();
            assert!(
                error.contains("第 2 段") && error.contains("时间基"),
                "{error}"
            );
            assert!(!rejected.exists());

            let error = merge(
                &[blue.clone(), mismatched],
                &rejected,
                MergeMode::Copy,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap_err();
            assert!(
                error.contains("第 2 段") && error.contains("兼容合并"),
                "{error}"
            );
            assert!(!rejected.exists());
            let digest = Sha256::digest(fs::read(&output).unwrap());
            assert!(merge(
                &[red.clone(), blue.clone()],
                &output,
                MergeMode::Copy,
                &ffmpeg,
                &ffprobe,
                &mut cancel
            )
            .await
            .unwrap_err()
            .contains("同名文件已存在"));
            assert_eq!(Sha256::digest(fs::read(&output).unwrap()), digest);

            let spoof = root.join("pretend.mp4");
            fs::write(&spoof, "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\nhttps://private.example/media?token=hidden\n#EXT-X-ENDLIST\n").unwrap();
            let rejected = root.join("playlist-rejected.mp4");
            let error = merge(
                &[red.clone(), spoof],
                &rejected,
                MergeMode::Compatible,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap_err();
            assert!(error.contains("第 2 段"));
            assert!(!error.contains("private"));
            assert!(!rejected.exists());
            assert_eq!(Sha256::digest(fs::read(&red).unwrap()), red_digest);
            assert_eq!(Sha256::digest(fs::read(&blue).unwrap()), blue_digest);
            assert!(!fs::read_dir(root).unwrap().any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".quickdownload-merge-")));
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn history_merge_compatible_scales_orders_and_fills_silent_segments() {
        tauri::async_runtime::block_on(async {
            let ffmpeg = executable("ffmpeg");
            let ffprobe = executable("ffprobe");
            let folder = tempfile::tempdir().unwrap();
            let root = folder.path();
            let silent = root.join("silent.mp4");
            let landscape = root.join("landscape.mkv");
            let output = root.join("merged.mp4");
            let subtitle = root.join("not-merged.srt");
            fs::write(&subtitle, "1\n00:00:00,100 --> 00:00:00,450\n样本\n").unwrap();
            fixture(&ffmpeg, &silent, "red", "54x96", None, None);
            fixture(
                &ffmpeg,
                &landscape,
                "blue",
                "128x72",
                Some(750),
                Some(&subtitle),
            );
            let videos = [silent, landscape];
            let (sender, mut cancel) = watch::channel(false);
            merge(
                &videos,
                &output,
                MergeMode::Compatible,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            let report = probe(&output, &ffprobe, &mut cancel).await.unwrap();
            assert_eq!(report.streams.len(), 2);
            let video = report.video().unwrap();
            assert_eq!(video.codec_name.as_deref(), Some("h264"));
            assert_eq!((video.width, video.height), (Some(54), Some(96)));
            assert_eq!(video.sample_aspect_ratio.as_deref(), Some("1:1"));
            assert_eq!(video.parameters["r_frame_rate"], "30/1");
            let audio = report.audio().unwrap();
            assert_eq!(audio.codec_name.as_deref(), Some("aac"));
            assert_eq!(audio.parameters["channels"], 2);
            assert_eq!(audio.parameters["sample_rate"], "48000");
            let first = pixel(&ffmpeg, &output, "0.2", "26:46");
            let second = pixel(&ffmpeg, &output, "1.05", "26:46");
            let frame_border = pixel(&ffmpeg, &output, "1.05", "26:6");
            assert!(first[0] > 200 && first[2] < 30, "{first:?}");
            assert!(second[2] > 200 && second[0] < 30, "{second:?}");
            assert!(
                frame_border.iter().all(|value| *value < 24),
                "{frame_border:?}"
            );
            assert!(loudest_sample(&ffmpeg, &output, "0.2") < 10);
            assert!(loudest_sample(&ffmpeg, &output, "1.05") > 1000);

            let mut realtime = ffmpeg_require_streams_command(&ffmpeg, true);
            realtime.args([
                "-re",
                "-f",
                "lavfi",
                "-i",
                "sine=duration=30",
                "-f",
                "null",
                "-",
            ]);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                sender.send_replace(true);
            });
            let cancelled =
                tokio::time::timeout(Duration::from_secs(3), run(realtime, &mut cancel, "failed"))
                    .await
                    .unwrap();
            assert!(matches!(cancelled, Err(error) if error == CANCELLED));
            let cancelled_output = root.join("cancelled.mp4");
            assert_eq!(
                merge(
                    &videos,
                    &cancelled_output,
                    MergeMode::Compatible,
                    &ffmpeg,
                    &ffprobe,
                    &mut cancel
                )
                .await
                .unwrap_err(),
                CANCELLED
            );
            assert!(!cancelled_output.exists());
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn history_merge_compatible_keeps_exact_spans_for_mixed_twelve_and_two_second_inputs() {
        tauri::async_runtime::block_on(async {
            let ffmpeg = executable("ffmpeg");
            let ffprobe = executable("ffprobe");
            let folder = tempfile::tempdir().unwrap();
            let long = folder.path().join("fixture.mp4");
            let short = folder.path().join("editing-source.mp4");
            let output = folder.path().join("ordered.mp4");
            command_output(&ffmpeg, |command| {
                command
                    .args([
                        "-hide_banner",
                        "-loglevel",
                        "error",
                        "-y",
                        "-f",
                        "lavfi",
                        "-i",
                        "testsrc2=size=640x360:rate=25",
                        "-f",
                        "lavfi",
                        "-i",
                        "sine=frequency=440:sample_rate=44100",
                        "-t",
                        "12",
                        "-c:v",
                        "libx264",
                        "-preset",
                        "fast",
                        "-pix_fmt",
                        "yuv420p",
                        "-c:a",
                        "aac",
                        "-movflags",
                        "+faststart",
                    ])
                    .arg(&long);
            });
            command_output(&ffmpeg, |command| {
                command
                    .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
                    .arg(&long)
                    .args([
                        "-t",
                        "2",
                        "-c:v",
                        "mpeg4",
                        "-q:v",
                        "4",
                        "-c:a",
                        "libmp3lame",
                        "-movflags",
                        "+faststart",
                    ])
                    .arg(&short);
            });
            let (_sender, mut cancel) = watch::channel(false);
            merge(
                &[long, short],
                &output,
                MergeMode::Compatible,
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            let result = probe(&output, &ffprobe, &mut cancel).await.unwrap();
            assert_eq!(result.format.duration(), Some(14.0));
            assert_eq!(result.stream_end(result.video().unwrap()), Some(14.0));
            assert_eq!(result.stream_end(result.audio().unwrap()), Some(14.0));
            let frames = command_output(&ffprobe, |command| {
                command
                    .args([
                        "-v",
                        "error",
                        "-select_streams",
                        "v:0",
                        "-count_frames",
                        "-show_entries",
                        "stream=nb_read_frames",
                        "-of",
                        "csv=p=0",
                    ])
                    .arg(&output);
            });
            assert_eq!(String::from_utf8_lossy(&frames).trim(), "420");
        });
    }
}
