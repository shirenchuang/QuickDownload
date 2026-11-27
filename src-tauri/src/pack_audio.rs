use crate::{
    audio_loudness::Target as LoudnessTarget,
    engine::safe_component,
    model::audio_formats::{Format, Rate},
    original_media::{files_in, original_audio_extension},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
};
use tempfile::{Builder, NamedTempFile};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    sync::watch,
};

pub const JOURNAL: &str = ".quickdownload-pack-audio.json";
const WORK_PREFIX: &str = ".quickdownload-pack-audio-work-";
const CANCELLED: &str = "任务已暂停";
const MAX_JOURNAL_BYTES: u64 = 1024 * 1024;
const MAX_PROBE_BYTES: u64 = 256 * 1024;
const MAX_ERROR_BYTES: u64 = 16 * 1024;
// Only direct local media containers are accepted. Playlist demuxers can open other files.
const VIDEO_DEMUXERS: &str =
    "mov,matroska,mpegts,mpegtsraw,mpeg,mxf,avi,flv,asf,asf_o,ogg,rm,nut,nsv";

#[derive(Deserialize)]
struct Probe {
    streams: Vec<Stream>,
}

#[derive(Deserialize)]
struct Stream {
    index: usize,
    codec_type: String,
    codec_name: Option<String>,
    channels: Option<u32>,
    #[serde(default)]
    disposition: Disposition,
}

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

#[derive(Clone, Copy)]
pub(crate) struct Encoding {
    pub(crate) extension: &'static str,
    muxer: &'static str,
    encoder: &'static str,
    rate: Option<Rate>,
    sample_rate: Option<u32>,
}

impl Encoding {
    pub(crate) fn original_extension(codec: Option<&str>) -> &'static str {
        match codec {
            Some(
                "pcm_u8" | "pcm_s16le" | "pcm_s24le" | "pcm_s32le" | "pcm_f32le" | "pcm_f64le",
            ) => "wav",
            Some("pcm_s16be" | "pcm_s24be" | "pcm_s32be") => "aiff",
            _ => original_audio_extension(codec),
        }
    }

    pub(crate) fn for_stream(
        format: &str,
        target: &Format,
        codec: Option<&str>,
        rate: Option<Rate>,
    ) -> Self {
        let original = Self::original_extension(codec);
        if format == "original" || (format == "best" && !matches!(original, "mka" | "ac3" | "eac3"))
        {
            let muxer = match original {
                "m4a" => "ipod",
                "mka" => "matroska",
                other => other,
            };
            return Self {
                extension: original,
                muxer,
                encoder: "copy",
                rate: None,
                sample_rate: None,
            };
        }
        if format == "best" {
            return Self {
                extension: "m4a",
                muxer: "ipod",
                encoder: "aac",
                rate: Some(Rate::Bitrate(192)),
                sample_rate: None,
            };
        }
        let (muxer, encoder, codec_name) = match format {
            "mp3" => ("mp3", "libmp3lame", "mp3"),
            "m4a" => ("ipod", "aac", "aac"),
            "aac" => ("adts", "aac", "aac"),
            "opus" => ("opus", "libopus", "opus"),
            "vorbis" => ("ogg", "libvorbis", "vorbis"),
            "flac" => ("flac", "flac", "flac"),
            "alac" => ("ipod", "alac", "alac"),
            "wav" => ("wav", "pcm_s16le", "pcm_s16le"),
            "aiff" => ("aiff", "pcm_s16be", "pcm_s16be"),
            _ => unreachable!("validated fixed audio format"),
        };
        Self {
            extension: target.extension.expect("fixed audio extension"),
            muxer,
            encoder: if !target.bitrate && codec == Some(codec_name) {
                "copy"
            } else {
                encoder
            },
            rate,
            sample_rate: None,
        }
    }

    pub(crate) fn editing_wav() -> Self {
        Self {
            extension: "wav",
            muxer: "wav",
            encoder: "pcm_s24le",
            rate: None,
            sample_rate: Some(48_000),
        }
    }

    pub(crate) fn at_48khz(mut self) -> Self {
        self.sample_rate = Some(48_000);
        self
    }

    pub(crate) fn mixes_to_stereo(self, channels: Option<u64>) -> bool {
        self.encoder == "libmp3lame" && channels.is_some_and(|count| count > 2)
    }

    pub(crate) fn copies_packets(self) -> bool {
        self.encoder == "copy"
    }

    pub(crate) fn output_arguments(self) -> Vec<String> {
        let mut arguments = vec!["-c:a".into(), self.encoder.into()];
        if let Some(rate) = self.rate {
            let (argument, value) = rate.ffmpeg(self.encoder);
            arguments.extend([argument.into(), value]);
        }
        if let Some(sample_rate) = self.sample_rate {
            arguments.extend(["-ar".into(), sample_rate.to_string()]);
        }
        if self.encoder == "flac" {
            // Input edit lists can produce a very short first decoded frame.
            arguments.extend(["-frame_size".into(), "4096".into()]);
        }
        arguments.extend(["-f".into(), self.muxer.into()]);
        arguments
    }

    pub(crate) fn apply(
        self,
        command: &mut Command,
        index: usize,
        channels: Option<u64>,
        output: &Path,
    ) {
        command.args([
            "-map",
            &format!("0:{index}"),
            "-map_metadata",
            "0",
            "-map_chapters",
            "-1",
            "-fflags",
            "+bitexact",
        ]);
        if self.mixes_to_stereo(channels) {
            command.args(["-ac", "2"]);
        } else if self.encoder == "libopus"
            && channels.is_some_and(|count| (3..=8).contains(&count))
        {
            command.args(["-mapping_family", "1"]);
        }
        command.args(self.output_arguments()).arg(output);
    }
}

struct Draft {
    file: NamedTempFile,
    stem: String,
    extension: &'static str,
    checksum: String,
}

#[derive(Serialize, Deserialize)]
struct TrackedFile {
    name: String,
    checksum: String,
}

#[derive(Default)]
struct Rollback {
    created: Vec<PathBuf>,
}

impl Drop for Rollback {
    fn drop(&mut self) {
        for path in &self.created {
            let _ = fs::remove_file(path);
        }
    }
}

pub(crate) struct ExportOptions<'a> {
    pub format: &'a str,
    pub bitrate: u32,
    pub audio_quality: Option<u8>,
    pub loudness: Option<LoudnessTarget>,
    pub ascii_filenames: bool,
    pub preserve_server_time: bool,
}

pub async fn export(
    staging: &Path,
    videos: &[PathBuf],
    options: ExportOptions<'_>,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Vec<PathBuf>, String> {
    let ExportOptions {
        format,
        bitrate,
        audio_quality,
        loudness,
        ascii_filenames,
        preserve_server_time,
    } = options;
    check_cancel(cancelled)?;
    let (target, rate) =
        crate::audio_export::validate_format(format, bitrate, audio_quality, loudness)?;
    managed_directory(staging)?;
    let sources = files_in(staging, videos.to_vec())?;
    clean_drafts(staging)?;
    let scratch = Builder::new()
        .prefix(WORK_PREFIX)
        .tempdir_in(staging)
        .map_err(|error| format!("无法准备素材包音轨目录。{error}"))?;
    let mut drafts = Vec::new();
    let track_label = if ascii_filenames { "track" } else { "音轨" };
    for video in &sources {
        let stem = video
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or("视频成品文件名无效")?;
        let stem = safe_component(stem);
        let audio = audio_streams(video, ffprobe, cancelled).await?;
        for (index, stream) in audio.iter().enumerate() {
            let encoding = crate::audio_export::track_encoding(
                format,
                target,
                stream.codec_name.as_deref(),
                rate,
                loudness,
            );
            let draft = NamedTempFile::new_in(scratch.path())
                .map_err(|error| format!("无法准备素材包音轨。{error}"))?;
            extract(
                video,
                stream,
                encoding,
                loudness,
                draft.path(),
                ffmpeg,
                cancelled,
            )
            .await?;
            if preserve_server_time {
                crate::file_times::inherit_modified(video, draft.as_file());
            }
            let checksum = checksum(draft.path(), cancelled).await?;
            drafts.push(Draft {
                file: draft,
                stem: format!("{stem}-{track_label}{:03}", index + 1),
                extension: encoding.extension,
                checksum,
            });
        }
    }
    finish(staging, scratch.path(), &sources, drafts, cancelled).await
}

async fn audio_streams(
    video: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Vec<Stream>, String> {
    let mut command = tool(ffprobe);
    command
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            VIDEO_DEMUXERS,
            "-show_entries",
            "stream=index,codec_type,codec_name,channels:stream_disposition=attached_pic",
            "-of",
            "json",
        ])
        .arg(video);
    let output = run(command, cancelled)
        .await
        .map_err(|error| add_context("无法读取素材包视频轨道", error))?;
    let probe: Probe = serde_json::from_slice(&output).map_err(|_| "无法读取素材包轨道信息")?;
    if !probe
        .streams
        .iter()
        .any(|stream| stream.codec_type == "video" && stream.disposition.attached_pic == 0)
    {
        return Err("素材包音轨需要包含实际视频轨道的成品".into());
    }
    let mut audio = probe
        .streams
        .into_iter()
        .filter(|stream| stream.codec_type == "audio")
        .collect::<Vec<_>>();
    if audio.is_empty() {
        return Err("视频成品没有可导出的音轨".into());
    }
    audio.sort_unstable_by_key(|stream| stream.index);
    Ok(audio)
}

async fn extract(
    video: &Path,
    stream: &Stream,
    encoding: Encoding,
    loudness: Option<LoudnessTarget>,
    output: &Path,
    ffmpeg: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut command = tool(ffmpeg);
    command
        .args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-xerror",
            "-abort_on",
            "empty_output_stream",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            VIDEO_DEMUXERS,
            "-i",
        ])
        .arg(video);
    if let Some(loudness) = loudness {
        let stereo = encoding.mixes_to_stereo(stream.channels.map(u64::from));
        let filter = crate::history_merge::measure_audio_filter(
            video,
            stream.index,
            stereo,
            loudness,
            None,
            ffmpeg,
            cancelled,
        )
        .await?;
        command.args(["-af", &filter]);
        crate::audio_loudness::clear_playback_gain(&mut command);
    }
    encoding.apply(
        &mut command,
        stream.index,
        stream.channels.map(u64::from),
        output,
    );
    let context = if matches!(encoding.rate, Some(Rate::Bitrate(_))) {
        "无法按所选格式和码率导出音轨，可尝试降低码率"
    } else if encoding.encoder == "copy" {
        "无法保留这条音轨的原始编码，可尝试选择固定音频格式"
    } else {
        "无法导出素材包音轨"
    };
    run(command, cancelled)
        .await
        .map_err(|error| add_context(context, error))?;
    if !fs::metadata(output).is_ok_and(|metadata| metadata.len() > 0) {
        return Err("下载组件未生成有效的素材包音轨".into());
    }
    Ok(())
}

fn tool(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}

async fn run(
    mut command: Command,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Vec<u8>, String> {
    check_cancel(cancelled)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("无法启动媒体组件。{error}"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let execution = async {
        tokio::try_join!(
            async { child.wait().await.map_err(|error| error.to_string()) },
            read_bounded(stdout, MAX_PROBE_BYTES),
            read_bounded(stderr, MAX_ERROR_BYTES),
        )
    };
    let result = tokio::select! {
        biased;
        _ = cancelled.changed() => {
            let _ = child.kill().await;
            return Err(CANCELLED.into());
        }
        result = execution => result,
    };
    let (status, output, errors) = match result {
        Ok(output) => output,
        Err(error) => {
            let _ = child.kill().await;
            return Err(error);
        }
    };
    check_cancel(cancelled)?;
    if status.success() {
        return Ok(output);
    }
    let detail = String::from_utf8_lossy(&errors);
    Err(detail
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || status.to_string(),
            |line| line.chars().take(240).collect(),
        ))
}

async fn read_bounded(reader: impl AsyncRead + Unpin, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("媒体组件返回的信息超出限制".into());
    }
    Ok(bytes)
}

fn check_cancel(cancelled: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancelled.borrow() {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}

fn add_context(context: &str, error: String) -> String {
    if error == CANCELLED {
        error
    } else {
        format!("{context}。{error}")
    }
}

fn managed_directory(directory: &Path) -> Result<(), String> {
    if !fs::symlink_metadata(directory).is_ok_and(|info| info.is_dir()) {
        return Err("素材包成品目录不可用".into());
    }
    #[cfg(windows)]
    {
        let parent = directory.parent().and_then(|path| path.canonicalize().ok());
        let expected = parent
            .zip(directory.file_name())
            .map(|(parent, name)| parent.join(name));
        if directory.canonicalize().ok() != expected || expected.is_none() {
            return Err("素材包成品目录不可用".into());
        }
    }
    Ok(())
}

fn clean_drafts(staging: &Path) -> Result<(), String> {
    let entries = fs::read_dir(staging).map_err(|error| format!("无法读取素材包目录。{error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法读取素材包目录。{error}"))?;
        if entry.file_type().is_ok_and(|kind| kind.is_dir())
            && entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(WORK_PREFIX))
        {
            managed_directory(&entry.path())?;
            fs::remove_dir_all(entry.path())
                .map_err(|error| format!("无法清理暂存音轨。{error}"))?;
        }
    }
    Ok(())
}

pub fn remove_journal(directory: &Path) -> Result<(), String> {
    managed_directory(directory)?;
    let journal = directory.join(JOURNAL);
    match fs::symlink_metadata(&journal) {
        Ok(info) if info.is_file() => {
            fs::remove_file(journal).map_err(|error| format!("无法清理素材包音轨记录。{error}"))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err("素材包音轨记录位置无效".into()),
    }
}

fn read_journal(staging: &Path) -> Result<Vec<TrackedFile>, String> {
    let path = staging.join(JOURNAL);
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_file() && info.len() <= MAX_JOURNAL_BYTES => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        _ => return Err("素材包音轨记录位置无效".into()),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("无法读取素材包音轨记录。{error}"))?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err("素材包音轨记录超出限制".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "无法读取素材包音轨记录".into())
}

async fn checksum(path: &Path, cancelled: &mut watch::Receiver<bool>) -> Result<String, String> {
    let read = async {
        let mut file = tokio::fs::File::open(path).await?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer).await?;
            if count == 0 {
                return Ok::<_, std::io::Error>(hex::encode(hash.finalize()));
            }
            hash.update(&buffer[..count]);
        }
    };
    tokio::select! {
        biased;
        _ = cancelled.changed() => Err(CANCELLED.into()),
        result = read => result.map_err(|error| format!("无法校验素材包音轨。{error}")),
    }
}

async fn previously_owned(
    staging: &Path,
    sources: &[PathBuf],
    cancelled: &mut watch::Receiver<bool>,
) -> Result<HashSet<String>, String> {
    let mut owned = HashSet::new();
    for tracked in read_journal(staging)? {
        let name = &tracked.name;
        if name.is_empty()
            || name.len() > 200
            || !name.contains("-音轨")
            || name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
            || tracked.checksum.len() != 64
            || !tracked
                .checksum
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err("素材包音轨记录包含无效文件名或校验值".into());
        }
        let path = staging.join(name);
        if sources.contains(&path) {
            continue;
        }
        if fs::symlink_metadata(&path).is_ok_and(|info| info.is_file())
            && checksum(&path, cancelled).await? == tracked.checksum
        {
            owned.insert(tracked.name);
        }
    }
    Ok(owned)
}

async fn finish(
    staging: &Path,
    scratch: &Path,
    sources: &[PathBuf],
    drafts: Vec<Draft>,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Vec<PathBuf>, String> {
    let owned = previously_owned(staging, sources, cancelled).await?;
    let mut reserved = HashSet::new();
    for entry in fs::read_dir(staging).map_err(|error| format!("无法读取素材包目录。{error}"))?
    {
        let entry = entry.map_err(|error| format!("无法读取素材包目录。{error}"))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !owned.contains(name.as_ref()) {
            reserved.insert(name.to_lowercase());
        }
    }
    let mut files = Vec::new();
    let mut destinations = Vec::new();
    for draft in &drafts {
        let name = (1..=1000)
            .find_map(|attempt| {
                let suffix = if attempt == 1 {
                    String::new()
                } else {
                    format!("-{attempt:02}")
                };
                let name = format!("{}{suffix}.{}", draft.stem, draft.extension);
                reserved.insert(name.to_lowercase()).then_some(name)
            })
            .ok_or("没有可用的素材包音轨文件名")?;
        destinations.push(staging.join(&name));
        files.push(TrackedFile {
            name,
            checksum: draft.checksum.clone(),
        });
    }
    let encoded = serde_json::to_vec(&files).map_err(|_| "无法准备素材包音轨记录")?;
    if encoded.len() as u64 > MAX_JOURNAL_BYTES {
        return Err("素材包音轨记录超出限制".into());
    }
    let mut journal = NamedTempFile::new_in(scratch)
        .map_err(|error| format!("无法准备素材包音轨记录。{error}"))?;
    journal
        .write_all(&encoded)
        .and_then(|()| journal.as_file().sync_all())
        .map_err(|error| format!("无法写入素材包音轨记录。{error}"))?;
    check_cancel(cancelled)?;
    for name in owned {
        fs::remove_file(staging.join(name))
            .map_err(|error| format!("无法替换上次生成的音轨。{error}"))?;
    }
    // Journal replacement precedes every output move so a restart can prove ownership.
    journal
        .persist(staging.join(JOURNAL))
        .map_err(|error| format!("无法保存素材包音轨记录。{}", error.error))?;
    let mut rollback = Rollback::default();
    for (draft, destination) in drafts.into_iter().zip(&destinations) {
        check_cancel(cancelled)?;
        draft
            .file
            .persist_noclobber(destination)
            .map_err(|error| format!("无法保存素材包音轨。{}", error.error))?;
        rollback.created.push(destination.clone());
    }
    check_cancel(cancelled)?;
    rollback.created.clear();
    Ok(destinations)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process, time::Duration};

    fn recipe(format: &str, bitrate: u32) -> ExportOptions<'_> {
        ExportOptions {
            format,
            bitrate,
            audio_quality: None,
            loudness: None,
            ascii_filenames: false,
            preserve_server_time: false,
        }
    }

    fn tool_path(name: &str) -> PathBuf {
        let resources = std::env::var_os("QD_TEST_RESOURCES").expect("bundled media resources");
        PathBuf::from(resources)
            .join("tools")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    fn output(tool: &Path, setup: impl FnOnce(&mut process::Command)) -> Vec<u8> {
        let mut command = process::Command::new(tool);
        setup(&mut command);
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn media(ffmpeg: &Path, path: &Path, setup: impl FnOnce(&mut process::Command)) {
        output(ffmpeg, |command| {
            command.args(["-hide_banner", "-loglevel", "error", "-y"]);
            setup(command);
            command.arg(path);
        });
    }

    fn actual_streams(ffprobe: &Path, path: &Path) -> serde_json::Value {
        let bytes = output(ffprobe, |command| {
            command
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=format_name:stream=codec_type,codec_name,bit_rate",
                    "-of",
                    "json",
                ])
                .arg(path);
        });
        serde_json::from_slice(&bytes).unwrap()
    }

    fn packet_hashes(ffprobe: &Path, path: &Path, stream: &str) -> String {
        let bytes = output(ffprobe, |command| {
            command
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    stream,
                    "-show_packets",
                    "-show_data_hash",
                    "sha256",
                    "-show_entries",
                    "packet=data_hash",
                    "-of",
                    "json",
                ])
                .arg(path);
        });
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let packets = report["packets"].as_array().unwrap();
        assert!(!packets.is_empty());
        let mut hash = Sha256::new();
        for packet in packets {
            hash.update(packet["data_hash"].as_str().unwrap());
        }
        hex::encode(hash.finalize())
    }

    fn waveform(ffmpeg: &Path, path: &Path, stream: &str) -> String {
        let samples = output(ffmpeg, |command| {
            command.args(["-v", "error", "-i"]).arg(path).args([
                "-map",
                stream,
                "-c:a",
                "pcm_s16le",
                "-f",
                "s16le",
                "pipe:1",
            ]);
        });
        assert!(!samples.is_empty());
        hex::encode(Sha256::digest(samples))
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn pack_audio_exports_every_track_with_real_codecs_and_recovers_safely() {
        tauri::async_runtime::block_on(async {
            let ffmpeg = tool_path("ffmpeg");
            let ffprobe = tool_path("ffprobe");
            let destination = tempfile::tempdir().unwrap();
            let staging = destination.path();
            let first = staging.join("片段 001.mkv");
            let second = staging.join("片段 002.mkv");
            media(&ffmpeg, &first, |command| {
                command.args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=64x48:rate=10:duration=0.8",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:duration=0.8",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=660:sample_rate=48000:duration=0.8",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:sample_rate=48000:duration=0.8",
                    "-map",
                    "0:v",
                    "-map",
                    "1:a",
                    "-map",
                    "2:a",
                    "-map",
                    "3:a",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "ultrafast",
                    "-c:a:0",
                    "aac",
                    "-b:a:0",
                    "64k",
                    "-c:a:1",
                    "pcm_s16le",
                    "-c:a:2",
                    "ac3",
                ]);
            });
            fs::copy(&first, &second).unwrap();
            let source_bytes = fs::read(&first).unwrap();
            let unrelated = staging.join("片段 002-音轨001.m4a");
            fs::write(&unrelated, b"unrelated sidecar").unwrap();
            let (_sender, mut cancel) = watch::channel(false);
            let originals = export(
                staging,
                &[second.clone(), first.clone()],
                recipe("original", 192),
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            let filenames: Vec<_> = originals
                .iter()
                .map(|path| path.file_name().unwrap().to_str().unwrap())
                .collect();
            assert_eq!(
                filenames,
                [
                    "片段 002-音轨001-02.m4a",
                    "片段 002-音轨002.wav",
                    "片段 002-音轨003.ac3",
                    "片段 001-音轨001.m4a",
                    "片段 001-音轨002.wav",
                    "片段 001-音轨003.ac3",
                ]
            );
            assert_eq!(
                packet_hashes(&ffprobe, &second, "a:0"),
                packet_hashes(&ffprobe, &originals[0], "a:0")
            );
            assert_eq!(
                waveform(&ffmpeg, &second, "0:a:1"),
                waveform(&ffmpeg, &originals[1], "0:a:0")
            );
            assert_eq!(
                packet_hashes(&ffprobe, &second, "a:2"),
                packet_hashes(&ffprobe, &originals[2], "a:0")
            );
            let again = export(
                staging,
                &[second.clone(), first.clone()],
                recipe("original", 192),
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            assert_eq!(again, originals);
            assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated sidecar");

            // Retry may replace owned files, but only when their previous digest still matches.
            let modified = &originals[1];
            fs::write(modified, b"new unrelated replacement").unwrap();
            let automatic = export(
                staging,
                std::slice::from_ref(&second),
                recipe("best", 192),
                &ffmpeg,
                &ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            assert_eq!(automatic[0], originals[0]);
            assert_eq!(automatic[1], staging.join("片段 002-音轨002-02.wav"));
            assert_eq!(automatic[2], staging.join("片段 002-音轨003.m4a"));
            assert_eq!(
                actual_streams(&ffprobe, &automatic[2])["streams"][0]["codec_name"],
                "aac"
            );
            assert_eq!(fs::read(modified).unwrap(), b"new unrelated replacement");
            assert!(!originals[3].exists());
            assert!(!originals[2].exists());

            for (format, suffix, codec, container) in [
                ("mp3", "mp3", "mp3", "mp3"),
                ("m4a", "m4a", "aac", "m4a"),
                ("aac", "aac", "aac", "aac"),
                ("opus", "opus", "opus", "ogg"),
                ("vorbis", "ogg", "vorbis", "ogg"),
                ("flac", "flac", "flac", "flac"),
                ("alac", "m4a", "alac", "m4a"),
                ("wav", "wav", "pcm_s16le", "wav"),
                ("aiff", "aiff", "pcm_s16be", "aiff"),
            ] {
                let files = export(
                    staging,
                    std::slice::from_ref(&first),
                    recipe(format, 128),
                    &ffmpeg,
                    &ffprobe,
                    &mut cancel,
                )
                .await
                .unwrap();
                assert_eq!(files.len(), 3);
                for path in &files {
                    let actual = actual_streams(&ffprobe, path);
                    assert_eq!(path.extension().unwrap(), suffix);
                    assert_eq!(actual["streams"].as_array().unwrap().len(), 1);
                    assert_eq!(actual["streams"][0]["codec_type"], "audio");
                    assert_eq!(
                        actual["streams"][0]["codec_name"], codec,
                        "{format}: {actual}"
                    );
                    assert!(actual["format"]["format_name"]
                        .as_str()
                        .unwrap()
                        .split(',')
                        .any(|name| name == container));
                }
                if matches!(format, "flac" | "alac" | "wav" | "aiff") {
                    assert_eq!(
                        waveform(&ffmpeg, &first, "0:a:1"),
                        waveform(&ffmpeg, &files[1], "0:a:0")
                    );
                }
                if format == "m4a" {
                    // A source already in AAC must still be encoded at the new requested bitrate.
                    assert_ne!(
                        packet_hashes(&ffprobe, &files[0], "a:0"),
                        packet_hashes(&ffprobe, &first, "a:0")
                    );
                    let rate = actual_streams(&ffprobe, &files[0])["streams"][0]["bit_rate"]
                        .as_str()
                        .unwrap()
                        .parse::<u32>()
                        .unwrap();
                    assert!((105_000..150_000).contains(&rate), "{rate}");
                }
            }
            let mut sizes = Vec::new();
            for quality in [0, 10] {
                let files = export(
                    staging,
                    std::slice::from_ref(&first),
                    ExportOptions {
                        audio_quality: Some(quality),
                        ..recipe("mp3", 192)
                    },
                    &ffmpeg,
                    &ffprobe,
                    &mut cancel,
                )
                .await
                .unwrap();
                assert_eq!(files.len(), 3);
                assert_eq!(
                    actual_streams(&ffprobe, &files[0])["streams"][0]["codec_name"],
                    "mp3"
                );
                sizes.push(fs::metadata(&files[0]).unwrap().len());
            }
            assert!(sizes[0] > sizes[1], "{sizes:?}");
            let paths = fs::read_dir(staging)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>();
            assert!(!paths
                .iter()
                .any(|name| name.to_string_lossy().starts_with(WORK_PREFIX)));
            assert_eq!(paths.len(), 8);
            assert_eq!(fs::read(&first).unwrap(), source_bytes);
            assert_eq!(fs::read(&second).unwrap(), source_bytes);
            remove_journal(staging).unwrap();
            assert!(!staging.join(JOURNAL).exists());
            assert_eq!(fs::read(&unrelated).unwrap(), b"unrelated sidecar");
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    fn pack_audio_rejects_missing_video_or_audio_and_reaps_cancelled_component() {
        tauri::async_runtime::block_on(async {
            let ffmpeg = tool_path("ffmpeg");
            let ffprobe = tool_path("ffprobe");
            let staging = tempfile::tempdir().unwrap();
            let directory = staging.path();
            let silent = directory.join("silent.mp4");
            let disguised_audio = directory.join("audio-only.mp4");
            media(&ffmpeg, &silent, |command| {
                command.args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=size=64x48:duration=0.5",
                    "-c:v",
                    "libx264",
                ]);
            });
            media(&ffmpeg, &disguised_audio, |command| {
                command.args([
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=0.5",
                    "-c:a",
                    "aac",
                ]);
            });
            let (sender, mut cancel) = watch::channel(false);
            for (source, contains) in [(silent, "可导出的音轨"), (disguised_audio, "实际视频轨道")]
            {
                let error = export(
                    directory,
                    &[source],
                    recipe("mp3", 128),
                    &ffmpeg,
                    &ffprobe,
                    &mut cancel,
                )
                .await
                .unwrap_err();
                assert!(error.contains(contains), "{error}");
                assert!(!directory.join(JOURNAL).exists());
            }
            let mut command = tool(&ffmpeg);
            command.args([
                "-nostdin",
                "-v",
                "error",
                "-re",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=30",
                "-f",
                "null",
                "-",
            ]);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(120)).await;
                sender.send_replace(true);
            });
            let result = tokio::time::timeout(Duration::from_secs(3), run(command, &mut cancel))
                .await
                .unwrap();
            assert_eq!(result.unwrap_err(), CANCELLED);

            let (_sender, mut cancel) = watch::channel(false);
            let mut flood = tool(&ffmpeg);
            flood.args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=30",
                "-c:a",
                "pcm_s16le",
                "-f",
                "s16le",
                "pipe:1",
            ]);
            let result = tokio::time::timeout(Duration::from_secs(3), run(flood, &mut cancel))
                .await
                .unwrap();
            assert!(result.unwrap_err().contains("超出限制"));
        });
    }

    #[cfg(unix)]
    #[test]
    fn journal_cleanup_never_follows_staged_symlinks() {
        use std::os::unix::fs::symlink;
        let temporary = tempfile::tempdir().unwrap();
        let actual = temporary.path().join("actual");
        let link = temporary.path().join("linked");
        fs::create_dir(&actual).unwrap();
        fs::write(actual.join(JOURNAL), "protected").unwrap();
        symlink(&actual, &link).unwrap();
        assert!(remove_journal(&link).is_err());
        assert_eq!(
            fs::read_to_string(actual.join(JOURNAL)).unwrap(),
            "protected"
        );
        symlink(actual.join(JOURNAL), temporary.path().join(JOURNAL)).unwrap();
        assert!(remove_journal(temporary.path()).is_err());
        assert_eq!(
            fs::read_to_string(actual.join(JOURNAL)).unwrap(),
            "protected"
        );
    }
}
