use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

use crate::history_merge::local_input;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlaybackRecommendation {
    SaveCopy,
    SaveSubtitleCopy,
    UseCompatiblePlayer,
    PreserveSubtitleTracks,
}

pub(crate) async fn playback_recommendation(
    source: &Path,
    ffprobe: &Path,
    subtitle_mkv: bool,
) -> Option<PlaybackRecommendation> {
    if !subtitle_mkv && !has_extension(source, "mp4") && !has_extension(source, "m4v") {
        return None;
    }
    let (_cancel, mut cancelled) = watch::channel(false);
    let media = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        probe(source, ffprobe, &mut cancelled),
    )
    .await
    .ok()?
    .ok()?;
    media.playback_recommendation(subtitle_mkv)
}

pub(crate) async fn caption_mp4_needs_conversion(
    source: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<bool, String> {
    let media = probe(source, ffprobe, cancel).await?;
    if media
        .streams
        .iter()
        .any(|stream| stream.is_hdr() || stream.has_alpha())
    {
        return Err("这段视频含 HDR 或透明画面，请选择软字幕 MKV 保留画面。".into());
    }
    media.validate_source(Target::Mp4)?;
    media
        .transcode_args(Target::Mp4, false)
        .map_err(|error| format!("软字幕 MP4 无法保留原有轨道。请改选软字幕 MKV。{error}"))?;
    Ok(media.streams.iter().any(|stream| {
        stream.real_video() && !stream.h264()
            || stream.codec_type == "audio" && !stream.aac()
            || stream.disposition.attached_pic != 0
                && !matches!(stream.codec_name.as_deref(), Some("mjpeg" | "png" | "bmp"))
    }))
}

pub(crate) const PRORES_COLOR: &str = "ProRes 422 LT 需要无透明通道的 SDR 视频";
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Mp4,
    ProResMov,
}

impl Target {
    fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::ProResMov => "mov",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "剪辑兼容 MP4",
            Self::ProResMov => "ProRes MOV",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ExportFormat {
    Mp4,
    Prores,
    Mkv,
}

impl ExportFormat {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Prores => "mov",
            Self::Mkv => "mkv",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Mp4 => Target::Mp4.label(),
            Self::Prores => Target::ProResMov.label(),
            Self::Mkv => "快速 MKV",
        }
    }
}

pub struct NormalizeOptions {
    pub target: Target,
    pub split_chapters: bool,
    pub retain_inputs: bool,
    pub keep_source: bool,
    pub preserve_server_time: bool,
}

#[derive(Deserialize)]
struct Media {
    streams: Vec<Stream>,
    format: Format,
    #[serde(default)]
    chapters: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct Format {
    format_name: String,
    #[serde(default)]
    tags: Tags,
}

#[derive(Default, Deserialize)]
struct Tags {
    major_brand: Option<String>,
}

#[derive(Deserialize)]
struct Stream {
    index: usize,
    codec_type: String,
    codec_name: Option<String>,
    codec_tag_string: Option<String>,
    profile: Option<String>,
    pix_fmt: Option<String>,
    color_transfer: Option<String>,
    channels: Option<u32>,
    sample_rate: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    #[serde(default)]
    disposition: Disposition,
    #[serde(default)]
    tags: StreamTags,
}

#[derive(Default, Deserialize)]
struct StreamTags {
    #[serde(alias = "ALPHA_MODE")]
    alpha_mode: Option<String>,
    language: Option<String>,
}

#[derive(Default, Deserialize)]
struct Disposition {
    #[serde(default)]
    attached_pic: u8,
}

impl Stream {
    fn real_video(&self) -> bool {
        self.codec_type == "video" && self.disposition.attached_pic == 0
    }

    fn is_hdr(&self) -> bool {
        self.real_video()
            && matches!(
                self.color_transfer.as_deref(),
                Some("smpte2084" | "arib-std-b67")
            )
    }

    fn has_alpha(&self) -> bool {
        self.real_video()
            && (self.tags.alpha_mode.as_deref() == Some("1")
                || self.pix_fmt.as_deref().is_some_and(|format| {
                    [
                        "yuva", "gbrap", "rgba", "bgra", "argb", "abgr", "ayuv", "ya",
                    ]
                    .iter()
                    .any(|prefix| format.starts_with(prefix))
                }))
    }

    fn h264(&self) -> bool {
        self.codec_name.as_deref() == Some("h264")
            && matches!(self.pix_fmt.as_deref(), Some("yuv420p" | "yuvj420p"))
    }

    fn aac(&self) -> bool {
        self.codec_name.as_deref() == Some("aac") && self.profile.as_deref() == Some("LC")
    }

    fn prores_lt(&self) -> bool {
        self.codec_name.as_deref() == Some("prores")
            && self.profile.as_deref() == Some("LT")
            && self.pix_fmt.as_deref() == Some("yuv422p10le")
    }

    fn pcm_48khz(&self) -> bool {
        self.codec_name.as_deref() == Some("pcm_s24le")
            && self.sample_rate.as_deref() == Some("48000")
    }

    fn generated_chapter_track(&self, media: &Media) -> bool {
        !media.chapters.is_empty()
            && self.codec_type == "data"
            && self.codec_name.as_deref() == Some("bin_data")
            && self.codec_tag_string.as_deref() == Some("text")
    }
}

fn quicktime_language(language: &str) -> &str {
    // FFmpeg uses the legacy Macintosh language table when writing MOV.
    match language {
        "zho" => "chi",
        "deu" => "ger",
        "nld" => "dut",
        "swe" => "sve",
        "ell" => "gre",
        "isl" => "ice",
        "fas" => "per",
        "gle" => "iri",
        "sqi" => "alb",
        "mkd" => "mac",
        "hye" => "arm",
        "kat" => "geo",
        "bod" => "tib",
        "mya" => "bur",
        "msa" => "may",
        "cym" => "wel",
        "eus" => "baq",
        "fre" => "fra",
        "cze" => "ces",
        _ => language,
    }
}

impl Media {
    fn playback_recommendation(&self, subtitle_mkv: bool) -> Option<PlaybackRecommendation> {
        if subtitle_mkv {
            if !self
                .format
                .format_name
                .split(',')
                .any(|name| name == "matroska")
                || !self.streams.iter().any(Stream::real_video)
                || !self
                    .streams
                    .iter()
                    .any(|stream| stream.codec_type == "subtitle")
            {
                return None;
            }
        } else if !self.format.format_name.split(',').any(|name| name == "mp4")
            || !self
                .streams
                .iter()
                .any(|stream| stream.real_video() && stream.codec_name.as_deref() == Some("vp9"))
        {
            return None;
        }
        if self
            .streams
            .iter()
            .any(|stream| stream.is_hdr() || stream.has_alpha())
        {
            return Some(PlaybackRecommendation::UseCompatiblePlayer);
        }
        if subtitle_mkv {
            return Some(if self.transcode_args(Target::Mp4, false).is_ok() {
                PlaybackRecommendation::SaveSubtitleCopy
            } else {
                PlaybackRecommendation::PreserveSubtitleTracks
            });
        }
        Some(PlaybackRecommendation::SaveCopy)
    }

    fn matches_target(&self, path: &Path, target: Target) -> bool {
        has_extension(path, target.extension())
            && self
                .format
                .format_name
                .split(',')
                .any(|name| name == target.extension())
            && self
                .format
                .tags
                .major_brand
                .as_deref()
                .is_some_and(|brand| (brand.trim() == "qt") == (target == Target::ProResMov))
            && self.streams.iter().any(Stream::real_video)
            && self.streams.iter().all(|stream| {
                if stream.real_video() {
                    match target {
                        Target::Mp4 => {
                            stream.h264() && stream.codec_tag_string.as_deref() == Some("avc1")
                        }
                        Target::ProResMov => {
                            stream.prores_lt() && stream.codec_tag_string.as_deref() == Some("apcs")
                        }
                    }
                } else if stream.codec_type == "audio" {
                    match target {
                        Target::Mp4 => stream.aac(),
                        Target::ProResMov => stream.pcm_48khz(),
                    }
                } else {
                    true
                }
            })
    }

    fn validate_source(&self, target: Target) -> Result<(), String> {
        if !self.streams.iter().any(Stream::real_video) {
            return Err(format!("{} 需要至少一条视频轨道", target.label()));
        }
        if target == Target::ProResMov
            && self
                .streams
                .iter()
                .any(|stream| stream.is_hdr() || stream.has_alpha())
        {
            return Err(PRORES_COLOR.into());
        }
        if self.streams.iter().any(Stream::is_hdr) {
            return Err("剪辑兼容 MP4 面向 SDR。请用普通 MP4 或随来源导出 HDR".into());
        }
        Ok(())
    }

    fn transcode_args(&self, target: Target, clip: bool) -> Result<Vec<String>, String> {
        let mut args = vec![
            "-map_metadata".into(),
            "0".into(),
            "-map_chapters".into(),
            if clip { "-1" } else { "0" }.into(),
            "-c".into(),
            "copy".into(),
        ];
        for (index, stream) in self
            .streams
            .iter()
            .filter(|stream| {
                if clip {
                    stream.real_video() || stream.codec_type == "audio"
                } else {
                    !stream.generated_chapter_track(self)
                }
            })
            .enumerate()
        {
            args.extend(["-map".into(), format!("0:{}", stream.index)]);
            if target == Target::ProResMov {
                if let Some(language) = stream.tags.language.as_deref() {
                    let compatible = quicktime_language(language);
                    if compatible != language {
                        args.extend([
                            format!("-metadata:s:{index}"),
                            format!("language={compatible}"),
                        ]);
                    }
                }
            }
            if stream.real_video() {
                let compatible = match target {
                    Target::Mp4 => {
                        args.extend([format!("-tag:{index}"), "avc1".into()]);
                        let compatible = !clip && stream.h264();
                        if !compatible {
                            args.extend([
                                format!("-c:{index}"),
                                "libx264".into(),
                                format!("-preset:{index}"),
                                "fast".into(),
                                format!("-crf:{index}"),
                                "18".into(),
                                format!("-pix_fmt:{index}"),
                                "yuv420p".into(),
                            ]);
                        }
                        compatible
                    }
                    Target::ProResMov => {
                        args.extend([format!("-tag:{index}"), "apcs".into()]);
                        let compatible = !clip && stream.prores_lt();
                        if !compatible {
                            args.extend([
                                format!("-c:{index}"),
                                "prores_ks".into(),
                                format!("-profile:{index}"),
                                "lt".into(),
                                format!("-pix_fmt:{index}"),
                                "yuv422p10le".into(),
                            ]);
                        }
                        compatible
                    }
                };
                if !compatible
                    && [stream.width, stream.height]
                        .into_iter()
                        .flatten()
                        .any(|dimension| dimension % 2 == 1)
                {
                    args.extend([
                        format!("-filter:{index}"),
                        "pad=ceil(iw/2)*2:ceil(ih/2)*2".into(),
                    ]);
                }
                continue;
            }
            match stream.codec_type.as_str() {
                "audio" if target == Target::ProResMov && (clip || !stream.pcm_48khz()) => {
                    args.extend([
                        format!("-c:{index}"),
                        "pcm_s24le".into(),
                        format!("-ar:{index}"),
                        "48000".into(),
                    ]);
                }
                "audio" if target == Target::Mp4 && (clip || !stream.aac()) => {
                    let bitrate = match stream.channels {
                        Some(1) => "128k",
                        Some(3..) => "384k",
                        _ => "192k",
                    };
                    args.extend([
                        format!("-c:{index}"),
                        "aac".into(),
                        format!("-profile:{index}"),
                        "aac_low".into(),
                        format!("-b:{index}"),
                        bitrate.into(),
                    ]);
                }
                "video" if stream.disposition.attached_pic != 0 => {
                    args.extend([format!("-disposition:{index}"), "attached_pic".into()]);
                    if !matches!(stream.codec_name.as_deref(), Some("mjpeg" | "png" | "bmp")) {
                        args.extend([format!("-c:{index}"), "mjpeg".into()]);
                    }
                }
                "subtitle"
                    if matches!(
                        stream.codec_name.as_deref(),
                        Some("subrip" | "webvtt" | "text")
                    ) =>
                {
                    args.extend([format!("-c:{index}"), "mov_text".into()]);
                }
                "audio" => {}
                "subtitle" if stream.codec_name.as_deref() == Some("mov_text") => {}
                "data" | "subtitle" | "attachment" => {
                    return Err(format!(
                        "{} 无法保留这个轨道（{}）。请选择 MKV",
                        target.label(),
                        stream.codec_name.as_deref().unwrap_or(&stream.codec_type),
                    ));
                }
                _ => {
                    return Err(format!(
                        "{} 无法保留 {} 轨道",
                        target.label(),
                        stream.codec_type
                    ));
                }
            }
        }
        args.extend(["-movflags".into(), "+faststart".into()]);
        Ok(args)
    }

    fn expected_stream_count(&self) -> usize {
        self.streams
            .iter()
            .filter(|stream| !stream.generated_chapter_track(self))
            .count()
    }
}

pub struct NormalizedVideos {
    pub main: Vec<PathBuf>,
    pub temporary_inputs: Vec<PathBuf>,
}

pub async fn normalize(
    staging: &Path,
    reported: Vec<PathBuf>,
    options: NormalizeOptions,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<NormalizedVideos, String> {
    let NormalizeOptions {
        target,
        split_chapters,
        retain_inputs,
        keep_source,
        preserve_server_time,
    } = options;
    let mut paths = crate::original_media::files_in(staging, reported)?;
    let main_outputs = paths.iter().map(|path| output_path(path, target)).collect();
    clear_drafts(staging)?;
    if keep_source {
        if let Some(directory) = crate::output_inventory::editing_source_directory(staging)? {
            clear_drafts(&directory)?;
        }
    }
    if split_chapters {
        let directory = staging.join("章节");
        match fs::symlink_metadata(&directory) {
            Ok(info) if info.is_dir() => {
                clear_drafts(&directory)?;
                if keep_source {
                    if let Some(sources) =
                        crate::output_inventory::editing_source_directory(&directory)?
                    {
                        clear_drafts(&sources)?;
                    }
                }
                let mut chapters = regular_media_in(&directory, target)?;
                // On retry a previously converted chapter can coexist with its restaged MKV.
                let mkv_stems: HashSet<_> = chapters
                    .iter()
                    .filter(|path| has_extension(path, "mkv"))
                    .filter_map(|path| path.file_stem().map(|stem| stem.to_owned()))
                    .collect();
                chapters.retain(|path| {
                    !has_extension(path, target.extension())
                        || !path
                            .file_stem()
                            .is_some_and(|stem| mkv_stems.contains(stem))
                });
                paths.extend(chapters);
            }
            Ok(_) => return Err("章节成品目录不可用".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(format!("无法读取章节成品。{error}")),
        }
    }
    let outputs = paths
        .iter()
        .map(|path| output_path(path, target))
        .collect::<HashSet<_>>();
    if outputs.len() != paths.len() {
        return Err(format!(
            "多个视频将保存成同一个 {} 文件。请调整轨道选择或文件命名",
            target.extension().to_uppercase()
        ));
    }
    let mut converted = Vec::new();
    for source in paths {
        if let Some(output) = prepare(&source, target, ffmpeg, ffprobe, cancelled).await? {
            converted.push(output);
        }
    }
    check_cancel(cancelled)?;
    let mut temporary_inputs = Vec::new();
    for conversion in converted {
        if keep_source {
            preserve_source(&conversion.source, preserve_server_time, cancelled).await?;
        }
        if let Some(source) =
            conversion.commit(retain_inputs || keep_source, preserve_server_time)?
        {
            temporary_inputs.push(source);
        }
    }
    Ok(NormalizedVideos {
        main: main_outputs,
        temporary_inputs,
    })
}

pub(crate) async fn preserve_source(
    source: &Path,
    preserve_server_time: bool,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    use crate::output_inventory::{editing_source_directory, EDITING_SOURCES};

    check_cancel(cancelled)?;
    let parent = source.parent().ok_or("无法定位转换前的媒体目录")?;
    let name = source.file_name().ok_or("无法定位转换前的媒体")?;
    let path = parent.join(EDITING_SOURCES);
    let write_error = |error| format!("无法保留转换前的媒体。{error}");
    match fs::create_dir(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(write_error(error)),
    }
    let directory = editing_source_directory(parent)?.ok_or("无法打开转换前的媒体目录")?;
    let destination = directory.join(name);
    if fs::hard_link(source, &destination).is_ok() {
        return Ok(());
    }
    // A removable volume can lack hard links. Publish the fallback copy only after it is complete.
    let draft = tempfile::Builder::new()
        .prefix(".quickdownload-edit-source-")
        .suffix(".tmp")
        .tempfile_in(&directory)
        .map_err(write_error)?;
    let mut output = tokio::fs::File::from_std(draft.reopen().map_err(write_error)?);
    let mut input = tokio::fs::File::open(source).await.map_err(write_error)?;
    tokio::select! {
        biased;
        _ = cancelled.changed() => return Err("任务已暂停".into()),
        copied = tokio::io::copy(&mut input, &mut output) => { copied.map_err(write_error)?; }
    }
    output.sync_all().await.map_err(write_error)?;
    drop(output);
    if preserve_server_time {
        crate::file_times::inherit_modified(source, draft.as_file());
    }
    check_cancel(cancelled)?;
    draft
        .persist(destination)
        .map_err(|error| write_error(error.error))?;
    Ok(())
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

fn output_path(path: &Path, target: Target) -> PathBuf {
    if has_extension(path, target.extension()) {
        path.to_owned()
    } else {
        path.with_extension(target.extension())
    }
}

fn clear_drafts(directory: &Path) -> Result<(), String> {
    let entries =
        fs::read_dir(directory).map_err(|error| format!("无法读取剪辑转换目录。{error}"))?;
    for file in entries.filter_map(Result::ok).filter(|entry| {
        entry.file_type().is_ok_and(|kind| kind.is_file())
            && entry.file_name().to_str().is_some_and(|name| {
                name.starts_with(".quickdownload-edit-") && name.ends_with(".tmp")
            })
    }) {
        fs::remove_file(file.path())
            .map_err(|error| format!("无法清理上次剪辑转换的草稿。{error}"))?;
    }
    Ok(())
}

fn regular_media_in(directory: &Path, target: Target) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(directory).map_err(|error| format!("无法读取章节成品。{error}"))?;
    Ok(entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| has_extension(path, target.extension()) || has_extension(path, "mkv"))
        .collect())
}

struct Conversion {
    draft: tempfile::NamedTempFile,
    source: PathBuf,
    output: PathBuf,
}

impl Conversion {
    fn commit(
        self,
        retain_input: bool,
        preserve_server_time: bool,
    ) -> Result<Option<PathBuf>, String> {
        if preserve_server_time {
            crate::file_times::inherit_modified(&self.source, self.draft.as_file());
        }
        self.draft
            .persist(&self.output)
            .map_err(|error| format!("无法保存剪辑成品。{}", error.error))?;
        if self.source != self.output {
            if retain_input {
                return Ok(Some(self.source));
            }
            fs::remove_file(self.source)
                .map_err(|error| format!("无法清理剪辑转换前的临时文件。{error}"))?;
        }
        Ok(None)
    }
}

async fn prepare(
    source: &Path,
    target: Target,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Option<Conversion>, String> {
    let input = probe(source, ffprobe, cancelled).await?;
    input.validate_source(target)?;
    if input.matches_target(source, target) {
        return Ok(None);
    }

    let output = output_path(source, target);
    let draft = render_editing(source, &output, &input, target, ffmpeg, ffprobe, cancelled).await?;
    Ok(Some(Conversion {
        draft,
        source: source.to_owned(),
        output,
    }))
}

pub(crate) async fn export(
    source: &Path,
    destination: &Path,
    format: ExportFormat,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    if !destination.is_absolute() || !has_extension(destination, format.extension()) {
        return Err("请选择与转换格式对应的本机保存位置。".into());
    }
    if fs::symlink_metadata(destination).is_ok() {
        return Err("该文件名已被占用，请选择新的文件名。".into());
    }
    let mut input = probe(source, ffprobe, cancelled).await?;
    let draft = match format {
        ExportFormat::Mkv => {
            render_mkv(source, destination, &input, ffmpeg, ffprobe, cancelled).await?
        }
        ExportFormat::Mp4 | ExportFormat::Prores => {
            let target = if matches!(format, ExportFormat::Mp4) {
                Target::Mp4
            } else {
                Target::ProResMov
            };
            if input
                .streams
                .iter()
                .any(|stream| stream.is_hdr() || stream.has_alpha())
            {
                return Err("该视频含 HDR 或透明通道。请选择快速 MKV 保留原编码。".into());
            }
            input.validate_source(target)?;
            if target == Target::ProResMov {
                // The MOV muxer drops attached pictures. Leave the cover in the original video.
                input
                    .streams
                    .retain(|stream| stream.disposition.attached_pic == 0);
            }
            render_editing(
                source,
                destination,
                &input,
                target,
                ffmpeg,
                ffprobe,
                cancelled,
            )
            .await?
        }
    };
    check_cancel(cancelled)?;
    draft.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            "该文件名已被占用，请选择新的文件名。".to_owned()
        } else {
            format!("无法保存转换后的视频。{}", error.error)
        }
    })?;
    Ok(())
}

fn output_draft(destination: &Path) -> Result<tempfile::NamedTempFile, String> {
    let parent = destination.parent().ok_or("无法定位视频保存目录")?;
    tempfile::Builder::new()
        .prefix(".quickdownload-edit-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .map_err(|error| format!("无法准备视频成品。{error}"))
}

async fn mux(
    source: &Path,
    draft: &Path,
    container: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    ffmpeg: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let mut command = tool(ffmpeg);
    command.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    local_input(&mut command, source);
    command.args(args).args(["-f", container]).arg(draft);
    run(command, cancelled).await.map(|_| ())
}

async fn render_editing(
    source: &Path,
    output: &Path,
    input: &Media,
    target: Target,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<tempfile::NamedTempFile, String> {
    let args = input.transcode_args(target, false)?;
    let draft = output_draft(output)?;
    mux(
        source,
        draft.path(),
        target.extension(),
        args,
        ffmpeg,
        cancelled,
    )
    .await
    .map_err(|error| format!("无法转换 {}。{error}", target.label()))?;
    let result = probe(draft.path(), ffprobe, cancelled).await?;
    if !result.matches_target(output, target)
        || result.chapters.len() != input.chapters.len()
        || result.expected_stream_count() != input.expected_stream_count()
    {
        return Err(format!("{} 校验失败。原文件已保留", target.label()));
    }
    Ok(draft)
}

pub(crate) struct ClipRenderer {
    args: Vec<String>,
    target: Option<Target>,
    input: Media,
}

impl ClipRenderer {
    pub(crate) async fn prepare(
        source: &Path,
        format: ExportFormat,
        ffprobe: &Path,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Self, String> {
        let input = probe(source, ffprobe, cancel).await?;
        if !input.streams.iter().any(Stream::real_video) {
            return Err("成品没有可截取的视频轨道。".into());
        }
        let target = match format {
            ExportFormat::Mp4 => Some(Target::Mp4),
            ExportFormat::Prores => Some(Target::ProResMov),
            ExportFormat::Mkv => None,
        };
        let args = if let Some(target) = target {
            if input
                .streams
                .iter()
                .any(|stream| stream.is_hdr() || stream.has_alpha())
            {
                return Err("该成品含 HDR 或透明通道，请选择快速 MKV 保留原编码。".into());
            }
            input.transcode_args(target, true)?
        } else {
            let mut args = [
                "-map_metadata",
                "0",
                "-map_chapters",
                "-1",
                "-c",
                "copy",
                "-avoid_negative_ts",
                "make_zero",
            ]
            .map(str::to_owned)
            .to_vec();
            for stream in input
                .streams
                .iter()
                .filter(|stream| stream.real_video() || stream.codec_type == "audio")
            {
                args.extend(["-map".into(), format!("0:{}", stream.index)]);
            }
            args
        };
        Ok(Self {
            args,
            target,
            input,
        })
    }

    pub(crate) async fn render(
        &self,
        source: &Path,
        output: &Path,
        range: crate::clips::ClipRange,
        ffmpeg: &Path,
        ffprobe: &Path,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), String> {
        let container = self.target.map_or("matroska", Target::extension);
        let mut command = tool(ffmpeg);
        command
            .args([
                "-hide_banner",
                "-nostdin",
                "-loglevel",
                "error",
                "-xerror",
                "-n",
                "-ss",
            ])
            .arg(format!("{:.6}", range.start));
        local_input(&mut command, source);
        command
            .arg("-t")
            .arg(format!("{:.6}", range.end - range.start))
            .args(&self.args)
            .args(["-f", container])
            .arg(output);
        run(command, cancel)
            .await
            .map_err(|error| format!("无法截取本地视频。{error}"))?;
        let result = probe(output, ffprobe, cancel).await?;
        let tracks = |media: &Media| {
            media
                .streams
                .iter()
                .filter(|stream| stream.real_video() || stream.codec_type == "audio")
                .count()
        };
        let same_video = result.streams.iter().any(Stream::real_video);
        let valid_format = if let Some(target) = self.target {
            result.matches_target(output, target)
        } else {
            let source_tracks = self
                .input
                .streams
                .iter()
                .filter(|stream| stream.real_video() || stream.codec_type == "audio");
            source_tracks.zip(&result.streams).all(|(before, after)| {
                before.codec_type == after.codec_type
                    && before.codec_name == after.codec_name
                    && before.color_transfer == after.color_transfer
                    && before.has_alpha() == after.has_alpha()
            })
        };
        if !same_video || !valid_format || tracks(&self.input) != tracks(&result) {
            return Err("片段未通过音视频轨道校验，请调整范围或选择另一种导出方式。".into());
        }
        // A stream-copy file may declare a video stream without a decodable frame near a cut.
        let mut verify = tool(ffmpeg);
        verify.args([
            "-hide_banner",
            "-nostdin",
            "-loglevel",
            "error",
            "-xerror",
            "-abort_on",
            "empty_output",
        ]);
        local_input(&mut verify, output);
        verify.args(["-map", "0:V:0", "-frames:v", "1", "-f", "null", "-"]);
        run(verify, cancel)
            .await
            .map_err(|_| "片段没有可播放的画面。请加长范围或使用精确截取。")?;
        Ok(())
    }
}

async fn render_mkv(
    source: &Path,
    output: &Path,
    input: &Media,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<tempfile::NamedTempFile, String> {
    if !input.streams.iter().any(Stream::real_video) {
        return Err("成品没有可用的视频轨道。".into());
    }
    let mut args = ["-map_metadata", "0", "-map_chapters", "0", "-c", "copy"]
        .map(OsString::from)
        .to_vec();
    for (index, stream) in input
        .streams
        .iter()
        .filter(|stream| {
            !stream.generated_chapter_track(input) && stream.disposition.attached_pic == 0
        })
        .enumerate()
    {
        args.extend(["-map".into(), format!("0:{}", stream.index).into()]);
        if stream.codec_type == "subtitle" && stream.codec_name.as_deref() == Some("mov_text") {
            args.extend([format!("-c:{index}").into(), "srt".into()]);
        }
    }
    let covers: Vec<_> = input
        .streams
        .iter()
        .filter(|stream| stream.disposition.attached_pic != 0)
        .collect();
    let cover_dir = if covers.is_empty() {
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix(".quickdownload-covers-")
                .tempdir_in(output.parent().ok_or("无法定位视频保存目录")?)
                .map_err(|error| format!("无法准备视频封面。{error}"))?,
        )
    };
    if let Some(dir) = &cover_dir {
        let attachments = input
            .streams
            .iter()
            .filter(|stream| {
                stream.codec_type == "attachment" && stream.disposition.attached_pic == 0
            })
            .count();
        for (index, cover) in covers.iter().enumerate() {
            let (extension, mime, encoder) = match cover.codec_name.as_deref() {
                Some("png") => ("png", "image/png", "copy"),
                Some("mjpeg") => ("jpg", "image/jpeg", "copy"),
                _ => ("jpg", "image/jpeg", "mjpeg"),
            };
            let name = if index == 0 {
                format!("cover.{extension}")
            } else {
                format!("cover-{}.{extension}", index + 1)
            };
            let path = dir.path().join(&name);
            let mut command = tool(ffmpeg);
            command.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
            local_input(&mut command, source);
            command
                .arg("-map")
                .arg(format!("0:{}", cover.index))
                .args([
                    "-frames:v",
                    "1",
                    "-c:v",
                    encoder,
                    "-f",
                    "image2",
                    "-update",
                    "1",
                ])
                .arg(&path);
            run(command, cancelled)
                .await
                .map_err(|error| format!("无法保留视频封面。{error}"))?;
            let metadata = format!("-metadata:s:t:{}", attachments + index);
            args.extend([
                "-attach".into(),
                path.into_os_string(),
                metadata.clone().into(),
                format!("mimetype={mime}").into(),
                metadata.into(),
                format!("filename={name}").into(),
            ]);
        }
    }
    let draft = output_draft(output)?;
    mux(source, draft.path(), "matroska", args, ffmpeg, cancelled)
        .await
        .map_err(|error| format!("无法将现有轨道封装为 MKV。{error}"))?;
    let result = probe(draft.path(), ffprobe, cancelled).await?;
    let same_codecs = |kind: &str| {
        let media_codecs = |media: &Media| {
            media
                .streams
                .iter()
                .filter(|stream| stream.codec_type == kind && stream.disposition.attached_pic == 0)
                .map(|stream| stream.codec_name.clone())
                .collect::<Vec<_>>()
        };
        media_codecs(input) == media_codecs(&result)
    };
    let same_color = input
        .streams
        .iter()
        .filter(|stream| stream.real_video())
        .zip(result.streams.iter().filter(|stream| stream.real_video()))
        .all(|(before, after)| {
            before.color_transfer == after.color_transfer && before.has_alpha() == after.has_alpha()
        });
    if !result
        .format
        .format_name
        .split(',')
        .any(|name| name == "matroska")
        || result.chapters.len() != input.chapters.len()
        || result.expected_stream_count() != input.expected_stream_count()
        || result
            .streams
            .iter()
            .filter(|stream| stream.disposition.attached_pic != 0)
            .count()
            != covers.len()
        || !same_codecs("video")
        || !same_codecs("audio")
        || !same_color
    {
        return Err("MKV 轨道校验失败，未保存转换结果。".into());
    }
    Ok(draft)
}

fn tool(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null()).kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    command
}

fn check_cancel(cancelled: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancelled.borrow() {
        Err("任务已暂停".into())
    } else {
        Ok(())
    }
}

async fn run(
    mut command: Command,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Output, String> {
    check_cancel(cancelled)?;
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut stdout = child.stdout.take().expect("configured stdout");
    let mut stderr = child.stderr.take().expect("configured stderr");
    let collect = tokio::spawn(async move {
        let (mut stdout_bytes, mut stderr_bytes) = (Vec::new(), Vec::new());
        tokio::try_join!(
            stdout.read_to_end(&mut stdout_bytes),
            stderr.read_to_end(&mut stderr_bytes)
        )?;
        Ok::<_, std::io::Error>((stdout_bytes, stderr_bytes))
    });
    let status = tokio::select! {
        biased;
        _ = cancelled.changed() => {
            let _ = child.kill().await;
            collect.abort();
            return Err("任务已暂停".into());
        }
        result = child.wait() => result.map_err(|error| error.to_string())?,
    };
    let (stdout, stderr) = collect
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    check_cancel(cancelled)?;
    if status.success() {
        return Ok(Output {
            status,
            stdout,
            stderr,
        });
    }
    let detail = String::from_utf8_lossy(&stderr);
    let message = detail
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if message.is_empty() {
        Err(status.to_string())
    } else {
        Err(message.chars().take(400).collect())
    }
}

async fn probe(
    path: &Path,
    ffprobe: &Path,
    cancelled: &mut watch::Receiver<bool>,
) -> Result<Media, String> {
    let mut command = tool(ffprobe);
    command
        .args([
            "-v",
            "error",
            "-show_entries",
        "stream=index,codec_type,codec_name,codec_tag_string,profile,pix_fmt,color_transfer,sample_rate,channels,width,height:stream_disposition=attached_pic:stream_tags=alpha_mode,language:format=format_name:format_tags=major_brand:chapter=id",
            "-of",
            "json",
        ]);
    local_input(&mut command, path);
    let output = run(command, cancelled)
        .await
        .map_err(|error| format!("无法检查视频轨道。{error}"))?;
    serde_json::from_slice(&output.stdout).map_err(|error| format!("无法读取视频轨道。{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compatible_playback_offers_a_copy_only_when_it_can_preserve_the_picture() {
        let check = |codec, transfer, alpha, attached_pic, format| {
            let media: Media = serde_json::from_value(serde_json::json!({
                "format": {"format_name": format},
                "streams": [{
                    "index": 0, "codec_type": "video", "codec_name": codec,
                    "color_transfer": transfer, "tags": {"alpha_mode": alpha},
                    "disposition": {"attached_pic": attached_pic}
                }]
            }))
            .unwrap();
            media.playback_recommendation(false)
        };
        let mp4 = "mov,mp4,m4a,3gp,3g2,mj2";
        assert_eq!(
            check("vp9", "bt709", "0", 0, mp4),
            Some(PlaybackRecommendation::SaveCopy)
        );
        assert_eq!(
            check("vp9", "smpte2084", "0", 0, mp4),
            Some(PlaybackRecommendation::UseCompatiblePlayer)
        );
        assert_eq!(
            check("vp9", "bt709", "1", 0, mp4),
            Some(PlaybackRecommendation::UseCompatiblePlayer)
        );
        assert_eq!(check("vp9", "bt709", "0", 1, mp4), None);
        assert_eq!(check("h264", "bt709", "0", 0, mp4), None);
        assert_eq!(check("vp9", "bt709", "0", 0, "matroska,webm"), None);
        let mut mkv: Media = serde_json::from_value(serde_json::json!({
            "format": {"format_name": "matroska,webm"},
            "streams": [
                {"index": 0, "codec_type": "video", "codec_name": "h264", "pix_fmt": "yuv420p"},
                {"index": 1, "codec_type": "subtitle", "codec_name": "subrip"}
            ]
        }))
        .unwrap();
        assert_eq!(
            mkv.playback_recommendation(true),
            Some(PlaybackRecommendation::SaveSubtitleCopy)
        );
        mkv.streams[1].codec_name = Some("ass".into());
        assert_eq!(
            mkv.playback_recommendation(true),
            Some(PlaybackRecommendation::PreserveSubtitleTracks)
        );
        mkv.streams[0].color_transfer = Some("smpte2084".into());
        assert_eq!(
            mkv.playback_recommendation(true),
            Some(PlaybackRecommendation::UseCompatiblePlayer)
        );
        mkv.streams.pop();
        assert_eq!(mkv.playback_recommendation(true), None);
    }

    #[test]
    fn retains_input_when_an_audio_export_is_still_pending() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("media.mkv");
        let output = directory.path().join("media.mp4");
        fs::write(&source, b"source bytes").unwrap();
        let draft = tempfile::NamedTempFile::new_in(directory.path()).unwrap();
        fs::write(draft.path(), b"converted bytes").unwrap();
        let retained = Conversion {
            draft,
            source: source.clone(),
            output: output.clone(),
        }
        .commit(true, false)
        .unwrap();
        assert_eq!(retained, Some(source.clone()));
        assert_eq!(fs::read(source).unwrap(), b"source bytes");
        assert_eq!(fs::read(output).unwrap(), b"converted bytes");
    }

    #[tokio::test]
    async fn replacing_a_retained_source_keeps_the_updated_input_and_no_draft() {
        let directory = tempfile::tempdir().unwrap();
        let chapters = directory.path().join("章节");
        fs::create_dir(&chapters).unwrap();
        let source = chapters.join("chapter.mkv");
        fs::write(&source, b"first input").unwrap();
        let (cancel, mut cancelled) = watch::channel(false);
        preserve_source(&source, false, &mut cancelled)
            .await
            .unwrap();
        let sources = crate::output_inventory::editing_source_directory(&chapters)
            .unwrap()
            .unwrap();
        let retained = sources.join("chapter.mkv");
        assert_eq!(fs::read(&retained).unwrap(), b"first input");
        fs::remove_file(&source).unwrap();
        fs::write(&source, b"updated input").unwrap();
        preserve_source(&source, false, &mut cancelled)
            .await
            .unwrap();
        assert_eq!(fs::read(&retained).unwrap(), b"updated input");
        assert_eq!(fs::read_dir(&sources).unwrap().count(), 1);
        cancel.send_replace(true);
        assert!(preserve_source(&source, false, &mut cancelled)
            .await
            .is_err());
        assert_eq!(fs::read(&retained).unwrap(), b"updated input");
    }

    fn bundled_tool(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("bundled tool fixture"))
            .join("tools")
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn edit_mp4_preserves_video_packets_subtitles_cover_and_chapters() {
        let ffmpeg = bundled_tool("ffmpeg");
        let ffprobe = bundled_tool("ffprobe");
        let dir = tempfile::tempdir().unwrap();
        let subtitle = dir.path().join("subtitle.srt");
        fs::write(&subtitle, "1\n00:00:00,000 --> 00:00:01,000\nCaption\n").unwrap();
        let chapters = dir.path().join("chapters.txt");
        fs::write(&chapters, ";FFMETADATA1\ntitle=Editing fixture\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=2000\ntitle=Section 1\n").unwrap();
        let cover = dir.path().join("cover.jpg");
        let (sender, mut cancelled) = watch::channel(false);
        let mut create = tool(&ffmpeg);
        create
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=blue:s=64x64",
                "-frames:v",
                "1",
            ])
            .arg(&cover);
        run(create, &mut cancelled).await.unwrap();

        let source = dir.path().join("source.mp4");
        let mut create = tool(&ffmpeg);
        create
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=160x96:r=24",
                "-f",
                "lavfi",
                "-i",
                "sine=f=400",
            ])
            .arg("-i")
            .arg(&subtitle)
            .arg("-i")
            .arg(&cover)
            .args(["-f", "ffmetadata", "-i"])
            .arg(&chapters)
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map",
                "1:a:0",
                "-map",
                "2:s:0",
                "-map",
                "3:v:0",
                "-map_metadata",
                "4",
                "-metadata:s:a:0",
                "language=zho",
                "-metadata:s:a:1",
                "language=eng",
                "-map_chapters",
                "4",
                "-t",
                "2",
                "-c:v:0",
                "libx264",
                "-pix_fmt:v:0",
                "yuv420p",
                "-c:a",
                "ac3",
                "-c:s",
                "mov_text",
                "-c:v:1",
                "copy",
                "-disposition:v:1",
                "attached_pic",
            ])
            .arg(&source);
        run(create, &mut cancelled).await.unwrap();

        async fn video_hash(
            path: &Path,
            ffmpeg: &Path,
            cancelled: &mut watch::Receiver<bool>,
        ) -> Vec<u8> {
            let mut hash = tool(ffmpeg);
            hash.args(["-loglevel", "error", "-i"]).arg(path).args([
                "-map", "0:v:0", "-c", "copy", "-f", "hash", "-hash", "SHA256", "-",
            ]);
            run(hash, cancelled).await.unwrap().stdout
        }

        let before = probe(&source, &ffprobe, &mut cancelled).await.unwrap();
        assert_eq!(before.chapters.len(), 1, "source chapter");
        assert!(
            before
                .streams
                .iter()
                .any(|stream| stream.disposition.attached_pic != 0),
            "source cover"
        );
        let hash = video_hash(&source, &ffmpeg, &mut cancelled).await;
        let source_bytes = fs::read(&source).unwrap();
        let exports = dir.path().join("另存的文件");
        fs::create_dir(&exports).unwrap();
        for (format, audio_codec, subtitle_codec) in [
            (ExportFormat::Mp4, "aac", "mov_text"),
            (ExportFormat::Prores, "pcm_s24le", "mov_text"),
            (ExportFormat::Mkv, "ac3", "subrip"),
        ] {
            let copy = exports.join(format!("output.{}", format.extension()));
            export(&source, &copy, format, &ffmpeg, &ffprobe, &mut cancelled)
                .await
                .unwrap_or_else(|error| panic!("{}: {error}", format.label()));
            let inspected = probe(&copy, &ffprobe, &mut cancelled).await.unwrap();
            assert_eq!(inspected.chapters.len(), 1);
            assert_eq!(
                inspected
                    .streams
                    .iter()
                    .any(|stream| stream.disposition.attached_pic != 0),
                !matches!(format, ExportFormat::Prores)
            );
            for codec in [audio_codec, subtitle_codec] {
                assert!(inspected
                    .streams
                    .iter()
                    .any(|stream| stream.codec_name.as_deref() == Some(codec)));
            }
            let details = crate::history_merge::inspect_output(&copy, &ffprobe)
                .await
                .unwrap();
            let languages: Vec<_> = details
                .tracks
                .iter()
                .filter(|track| track.kind == "audio")
                .map(|track| track.language.as_deref())
                .collect();
            let chinese = if matches!(format, ExportFormat::Prores) {
                "chi"
            } else {
                "zho"
            };
            assert_eq!(
                languages,
                [Some(chinese), Some("eng")],
                "{}",
                format.label()
            );
            if !matches!(format, ExportFormat::Prores) {
                assert_eq!(video_hash(&copy, &ffmpeg, &mut cancelled).await, hash);
            }
            let saved = fs::read(&copy).unwrap();
            assert!(
                export(&source, &copy, format, &ffmpeg, &ffprobe, &mut cancelled)
                    .await
                    .is_err()
            );
            assert_eq!(fs::read(&copy).unwrap(), saved);
        }
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
        sender.send_replace(true);
        assert!(export(
            &source,
            &exports.join("cancelled.mkv"),
            ExportFormat::Mkv,
            &ffmpeg,
            &ffprobe,
            &mut cancelled
        )
        .await
        .is_err());
        assert_eq!(fs::read_dir(&exports).unwrap().count(), 3);
        sender.send_replace(false);
        cancelled.borrow_and_update();
        normalize(
            dir.path(),
            vec![source.clone()],
            NormalizeOptions {
                target: Target::Mp4,
                split_chapters: false,
                retain_inputs: false,
                keep_source: false,
                preserve_server_time: false,
            },
            &ffmpeg,
            &ffprobe,
            &mut cancelled,
        )
        .await
        .unwrap();
        let after = probe(&source, &ffprobe, &mut cancelled).await.unwrap();
        assert!(after.matches_target(&source, Target::Mp4));
        assert_eq!(after.chapters.len(), 1);
        assert!(after
            .streams
            .iter()
            .any(|stream| stream.disposition.attached_pic != 0));
        assert!(after
            .streams
            .iter()
            .any(|stream| stream.codec_name.as_deref() == Some("mov_text")));
        assert_eq!(video_hash(&source, &ffmpeg, &mut cancelled).await, hash);

        let hdr = dir.path().join("hdr.mp4");
        let mut command = tool(&ffmpeg);
        command.args(["-v", "error", "-i"]).arg(&source).args([
            "-map", "0:v:0", "-c", "copy", "-bsf:v",
            "h264_metadata=colour_primaries=9:transfer_characteristics=16:matrix_coefficients=9",
        ]).arg(&hdr);
        run(command, &mut cancelled).await.unwrap();
        assert!(probe(&hdr, &ffprobe, &mut cancelled)
            .await
            .unwrap()
            .streams
            .iter()
            .any(Stream::is_hdr));
        let blocked = exports.join("hdr-edit.mp4");
        let error = export(
            &hdr,
            &blocked,
            ExportFormat::Mp4,
            &ffmpeg,
            &ffprobe,
            &mut cancelled,
        )
        .await
        .unwrap_err();
        assert!(error.contains("HDR") && !blocked.exists());
        let hdr_copy = exports.join("hdr.mkv");
        export(
            &hdr,
            &hdr_copy,
            ExportFormat::Mkv,
            &ffmpeg,
            &ffprobe,
            &mut cancelled,
        )
        .await
        .unwrap();
        assert!(probe(&hdr_copy, &ffprobe, &mut cancelled)
            .await
            .unwrap()
            .streams
            .iter()
            .any(Stream::is_hdr));
        assert_eq!(
            video_hash(&hdr, &ffmpeg, &mut cancelled).await,
            video_hash(&hdr_copy, &ffmpeg, &mut cancelled).await
        );
    }
}
