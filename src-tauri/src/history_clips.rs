use crate::{
    audio_export,
    batch_media::Progress,
    clips::{self, ClipRange},
    editing_video::{ClipRenderer, ExportFormat},
    engine::safe_component,
    history_merge,
    output_folders::rename_exclusive,
    output_inventory::{decode_subtitle_text, retime_lyrics_as_srt},
    subtitle_export, track_export,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use tokio::{io::AsyncReadExt, sync::watch};

const SUBTITLE_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipResult {
    number: usize,
    name: Option<String>,
    subtitles: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    transcription_missing: bool,
    open_index: Option<usize>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    directory: Option<String>,
    results: Vec<ClipResult>,
    warnings: Vec<String>,
    cancelled: bool,
    #[serde(skip)]
    pub(crate) paths: Vec<PathBuf>,
}

pub(crate) struct ExportOptions<'a> {
    pub(crate) destination: &'a Path,
    pub(crate) content: Content<'a>,
    pub(crate) subtitles: bool,
    pub(crate) transcription: Option<&'a Path>,
    pub(crate) embedded_subtitle: Option<EmbeddedSubtitle>,
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
}

#[derive(Clone, Copy, Deserialize)]
pub(crate) struct EmbeddedSubtitle {
    pub(crate) track: subtitle_export::PreviewedTrack,
    pub(crate) include: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Content<'a> {
    Video(ExportFormat),
    Audio(&'a AudioOptions),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AudioOptions {
    track: usize,
    format: String,
    bitrate: u32,
    audio_quality: Option<u8>,
    loudness: Option<crate::audio_loudness::Target>,
}

pub(crate) fn validate(
    ranges: &[ClipRange],
    content: Content<'_>,
    subtitles: bool,
    transcription: bool,
) -> Result<(), String> {
    if !(1..=clips::MAX_RANGES).contains(&ranges.len())
        || ranges.iter().any(|range| {
            !range.valid()
                || range.end - range.start < 0.000_999_999
                || range.end * 1000.0 > crate::model::MAX_SAFE_JSON_INTEGER as f64
        })
    {
        return Err(format!(
            "请填写 1 到 {} 个有效片段，每个至少 0.001 秒。",
            clips::MAX_RANGES
        ));
    }
    if matches!(content, Content::Video(ExportFormat::Mkv)) && (subtitles || transcription) {
        return Err("要另存与片段对齐的字幕，请选择精确截取。".into());
    }
    if let Content::Audio(audio) = content {
        if subtitles {
            return Err("另存片段字幕需要选择精确视频导出。".into());
        }
        if transcription && audio.format == "original" {
            return Err("要另存与片段对齐的字幕，请选择精确音频格式。".into());
        }
        audio_export::validate_format(
            &audio.format,
            audio.bitrate,
            audio.audio_quality,
            audio.loudness,
        )?;
    }
    Ok(())
}

enum Renderer {
    Video(ClipRenderer),
    Audio(audio_export::Output),
}

async fn export_source_subtitles(
    source: &Path,
    tracks: &[history_merge::OutputTrack],
    scratch: &Path,
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(Vec<subtitle_export::Output>, Vec<String>), String> {
    let selected = tracks
        .iter()
        .filter(|track| track.subtitle_export.is_some_and(|support| support.text))
        .map(|track| track.index)
        .collect::<Vec<_>>();
    if selected.is_empty() {
        return Ok((Vec::new(), vec!["成品中没有可导出的内嵌文字字幕。".into()]));
    }
    let mut saved = Vec::new();
    let mut warnings = Vec::new();
    for output in subtitle_export::plan(tracks, &selected, subtitle_export::Format::Srt)? {
        history_merge::check_cancel(cancel)?;
        let result = history_merge::write_subtitle_tracks(
            source,
            scratch,
            std::slice::from_ref(&output),
            ffmpeg,
            cancel,
        )
        .await;
        let file = scratch.join(&output.name);
        if result.is_ok()
            && fs::metadata(&file).is_ok_and(|info| (1..=SUBTITLE_LIMIT).contains(&info.len()))
        {
            saved.push(output);
        } else {
            history_merge::check_cancel(cancel)?;
            warnings.push(format!(
                "字幕轨 {} 无法读取或超过 32 MiB。",
                output.index + 1
            ));
        }
    }
    Ok((saved, warnings))
}

fn save_subtitles(
    scratch: &Path,
    stage: &Path,
    stem: &str,
    outputs: &[subtitle_export::Output],
    range: ClipRange,
) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for output in outputs {
        let mut text = String::new();
        fs::File::open(scratch.join(&output.name))
            .and_then(|file| file.take(SUBTITLE_LIMIT + 1).read_to_string(&mut text))
            .map_err(|error| format!("无法读取片段字幕。{error}"))?;
        if text.len() as u64 > SUBTITLE_LIMIT {
            return Err("片段字幕超过读取上限。".into());
        }
        if let Some(text) = clips::retime(&text, range, "srt") {
            let name = format!("{stem}.{}", output.name);
            fs::write(stage.join(&name), text)
                .map_err(|error| format!("无法保存片段字幕。{error}"))?;
            files.push(name);
        }
    }
    Ok(files)
}

struct Transcription {
    format: String,
    text: String,
}

impl Transcription {
    async fn read(path: &Path) -> Result<Self, String> {
        let format = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(format.as_str(), "srt" | "vtt" | "ass" | "lrc") {
            return Err("请选择带时间的转写字幕文件。".into());
        }
        let mut bytes = Vec::new();
        tokio::fs::File::open(path)
            .await
            .map_err(|_| "无法打开转写字幕，请刷新成品清单。")?
            .take(SUBTITLE_LIMIT + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "无法读取转写字幕。")?;
        if bytes.len() as u64 > SUBTITLE_LIMIT {
            return Err("转写字幕超过 32 MiB，无法随片段保存。".into());
        }
        let text = decode_subtitle_text(&bytes, false).ok_or("无法识别转写字幕的文本编码。")?;
        Ok(Self { format, text })
    }

    fn save(&self, stage: &Path, stem: &str, range: ClipRange) -> Result<Option<String>, String> {
        let (text, extension) = if self.format == "lrc" {
            (retime_lyrics_as_srt(&self.text, range), "srt")
        } else {
            (
                clips::retime(&self.text, range, &self.format),
                self.format.as_str(),
            )
        };
        text.map(|text| {
            let name = format!("{stem}.{extension}");
            fs::write(stage.join(&name), text)
                .map_err(|error| format!("无法保存片段转写字幕。{error}"))?;
            Ok(name)
        })
        .transpose()
    }
}

pub(crate) async fn export(
    source: &Path,
    mut ranges: Vec<ClipRange>,
    options: ExportOptions<'_>,
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    validate(
        &ranges,
        options.content,
        options.subtitles,
        options.transcription.is_some()
            || options
                .embedded_subtitle
                .is_some_and(|subtitle| subtitle.include),
    )?;
    if let Some(subtitle) = options.embedded_subtitle {
        subtitle.track.verify(source)?;
    }
    crate::model::validate_selected_directory(options.destination)?;
    let media =
        history_merge::inspect_output_cancellable(source, options.ffprobe, &mut cancel).await?;
    for (index, range) in ranges.iter_mut().enumerate() {
        if let Some(duration) = media.duration {
            if range.end > duration + 0.001 {
                let label = if matches!(options.content, Content::Audio(_)) {
                    "成品"
                } else {
                    "视频"
                };
                return Err(format!("片段 {} 的结束时间超过了{label}时长。", index + 1));
            }
            range.end = range.end.min(duration);
            if !range.valid() {
                return Err(format!("片段 {} 没有可截取的时间。", index + 1));
            }
        }
    }
    let (mut renderer, extension) = match options.content {
        Content::Video(format) => (
            Renderer::Video(
                ClipRenderer::prepare(source, format, options.ffprobe, &mut cancel).await?,
            ),
            format.extension(),
        ),
        Content::Audio(audio) => {
            let track = media
                .tracks
                .iter()
                .find(|track| track.kind == "audio" && track.index == audio.track)
                .ok_or("请选择成品中可用的音轨。")?;
            let (target, rate) = audio_export::validate_format(
                &audio.format,
                audio.bitrate,
                audio.audio_quality,
                audio.loudness,
            )?;
            // Only the original format may retain packets across a cut.
            let codec = track
                .codec
                .as_deref()
                .filter(|_| audio.format == "original");
            let encoding =
                audio_export::track_encoding(&audio.format, target, codec, rate, audio.loudness);
            (
                Renderer::Audio(audio_export::Output {
                    index: track.index,
                    channels: track.channels,
                    encoding,
                    loudness: audio.loudness,
                    name: String::new(),
                }),
                encoding.extension,
            )
        }
    };
    history_merge::check_cancel(&cancel)?;
    let work = track_export::work_directory(source, options.destination, "片段")?;
    let directory = work.path().to_owned();
    let subtitle_scratch = tempfile::tempdir_in(&directory)
        .map_err(|error| format!("无法创建片段字幕临时目录。{error}"))?;
    let transcription = if let Some(path) = options.transcription {
        Some(Transcription::read(path).await?)
    } else if let Some(subtitle) = options
        .embedded_subtitle
        .filter(|subtitle| subtitle.include)
    {
        let tracks = subtitle_export::plan(
            &media.tracks,
            &[subtitle.track.index],
            subtitle_export::Format::Srt,
        )?;
        history_merge::write_subtitle_tracks_with_limit(
            source,
            subtitle_scratch.path(),
            &tracks,
            options.ffmpeg,
            &mut cancel,
            Some(SUBTITLE_LIMIT as usize + 1),
        )
        .await?;
        subtitle.track.verify(source)?;
        Some(Transcription::read(&subtitle_scratch.path().join(&tracks[0].name)).await?)
    } else {
        None
    };
    let (subtitles, warnings) = if options.subtitles {
        export_source_subtitles(
            source,
            &media.tracks,
            subtitle_scratch.path(),
            options.ffmpeg,
            &mut cancel,
        )
        .await?
    } else {
        (Vec::new(), Vec::new())
    };
    let mut receipt = Receipt {
        directory: None,
        results: Vec::new(),
        paths: Vec::new(),
        warnings,
        cancelled: false,
    };
    let stem = source
        .file_stem()
        .and_then(|name| name.to_str())
        .map(safe_component)
        .unwrap_or_else(|| "成品".into());
    let total = ranges.len();
    for (index, range) in ranges.into_iter().enumerate() {
        if *cancel.borrow() {
            break;
        }
        let number = index + 1;
        let label = format!("片段 {number:03}");
        progress(Progress {
            finished: index,
            total,
            current: label.clone(),
        });
        let name = format!("{stem} - {label}.{extension}");
        let saved = async {
            if let Some(subtitle) = options.embedded_subtitle {
                subtitle.track.verify(source)?;
            }
            let stage = tempfile::Builder::new()
                .prefix(".quickdownload-clip-")
                .tempdir_in(&directory)
                .map_err(|error| format!("无法准备片段。{error}"))?;
            let staged = stage.path().join(&name);
            match &mut renderer {
                Renderer::Video(renderer) => {
                    renderer
                        .render(
                            source,
                            &staged,
                            range,
                            options.ffmpeg,
                            options.ffprobe,
                            &mut cancel,
                        )
                        .await?
                }
                Renderer::Audio(track) => {
                    track.name.clone_from(&name);
                    history_merge::write_audio_tracks(
                        source,
                        stage.path(),
                        std::slice::from_ref(track),
                        Some(range),
                        options.ffmpeg,
                        &mut cancel,
                    )
                    .await?;
                }
            }
            let clip_stem = format!("{stem} - {label}");
            let mut subtitles = save_subtitles(
                subtitle_scratch.path(),
                stage.path(),
                &clip_stem,
                &subtitles,
                range,
            )?;
            let transcription_missing = if let Some(transcription) = &transcription {
                match transcription.save(stage.path(), &clip_stem, range)? {
                    Some(name) => {
                        subtitles.insert(0, name);
                        false
                    }
                    None => true,
                }
            } else {
                false
            };
            history_merge::check_cancel(&cancel)?;
            if let Some(subtitle) = options.embedded_subtitle {
                subtitle.track.verify(source)?;
            }
            let final_dir = directory.join(&label);
            rename_exclusive(stage.path(), &final_dir)
                .map_err(|error| format!("无法保存片段。{error}"))?;
            Ok::<_, String>((final_dir.join(&name), subtitles, transcription_missing))
        }
        .await;
        match saved {
            Ok((path, subtitles, transcription_missing)) => {
                let open_index = receipt.paths.len();
                receipt.paths.push(path);
                receipt.results.push(ClipResult {
                    number,
                    name: Some(name),
                    subtitles,
                    transcription_missing,
                    open_index: Some(open_index),
                    error: None,
                });
            }
            Err(_) if *cancel.borrow() => break,
            Err(error) => receipt.results.push(ClipResult {
                number,
                name: None,
                subtitles: Vec::new(),
                transcription_missing: false,
                open_index: None,
                error: Some(error),
            }),
        }
    }
    receipt.cancelled = *cancel.borrow() && receipt.results.len() < total;
    drop(subtitle_scratch);
    if !receipt.paths.is_empty() {
        receipt.directory = Some(work.keep().to_string_lossy().into_owned());
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[tokio::test]
    async fn exports_aligned_transcription_files_in_supported_formats() {
        let directory = tempfile::tempdir().unwrap();
        let range = ClipRange {
            start: 2.25,
            end: 4.0,
        };
        let cases = [
            ("SRT", "srt", "1\n00:00:02,000 --> 00:00:03,000\n保留\n\n2\n00:00:04,000 --> 00:00:05,000\n跳过",
             "00:00:00,000 --> 00:00:00,750\n保留"),
            ("vtt", "vtt", "WEBVTT\n\n00:02.000 --> 00:05.000 align:start\n保留\n\n00:00.000 --> 00:01.000\n跳过",
             "00:00:00.000 --> 00:00:01.750 align:start\n保留"),
            ("ass", "ass", "[Script Info]\nTitle: Fixture\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:02.00,0:00:05.00,Default,,0,0,0,,{\\b1}保留\nDialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,跳过",
             "0:00:00.00,0:00:01.75,Default,,0,0,0,,{\\b1}保留"),
            ("lrc", "srt", "[00:04.00]跳过\n[00:02.00]保留\n[00:02.00]同一刻\n[00:03.50]",
             "00:00:00,000 --> 00:00:01,250\n保留"),
        ];
        for (input, output, content, expected) in cases {
            let path = directory.path().join(format!("转写.{input}"));
            let bytes = if input == "SRT" {
                [
                    vec![0xff, 0xfe],
                    content.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                ]
                .concat()
            } else {
                content.as_bytes().to_vec()
            };
            fs::write(&path, &bytes).unwrap();
            let transcription = Transcription::read(&path).await.unwrap();
            let stem = format!("片段-{input}");
            let name = transcription
                .save(directory.path(), &stem, range)
                .unwrap()
                .unwrap();
            assert_eq!(name, format!("{stem}.{output}"));
            let text = fs::read_to_string(directory.path().join(name)).unwrap();
            assert!(text.contains(expected), "{text}");
            assert!(!text.contains("跳过"), "{text}");
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert!(transcription
                .save(
                    directory.path(),
                    "不相交",
                    ClipRange {
                        start: 1.01,
                        end: 1.5
                    }
                )
                .unwrap()
                .is_none());
        }
        assert!(!directory.path().join("不相交.srt").exists());
        assert!(validate(&[range], Content::Video(ExportFormat::Mkv), false, true).is_err());
        let original = AudioOptions {
            track: 0,
            format: "original".into(),
            bitrate: 192,
            audio_quality: None,
            loudness: None,
        };
        assert!(validate(&[range], Content::Audio(&original), false, true).is_err());
    }

    fn run(tool: &Path, configure: impl FnOnce(&mut Command)) -> Vec<u8> {
        let mut command = Command::new(tool);
        command.args(["-v", "error", "-nostdin"]);
        configure(&mut command);
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    fn first_pixel(ffmpeg: &Path, file: &Path) -> [u8; 3] {
        let image = run(ffmpeg, |command| {
            command.arg("-i").arg(file).args([
                "-map",
                "0:V:0",
                "-frames:v",
                "1",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "-",
            ]);
        });
        image[..3].try_into().unwrap()
    }

    #[tokio::test]
    #[ignore = "requires the bundled FFmpeg and ffprobe"]
    async fn clips_selected_audio_track_with_exact_formats_gain_and_partial_results() {
        use crate::audio_loudness::Target;
        use serde_json::Value;

        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let source = root.path().join("采访.mkv");
        run(ffmpeg, |command| {
            command
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:s=128x72:r=12:d=8",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=48000:d=8",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=880:sample_rate=48000:d=8",
                    "-map",
                    "0:v",
                    "-map",
                    "1:a",
                    "-map",
                    "2:a",
                    "-filter:a:1",
                    "volume='if(lt(t,4),0.15,2)':eval=frame",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "pcm_s24le",
                ])
                .arg(&source);
        });
        let original = fs::read(&source).unwrap();
        let destination = root.path().join("exports");
        fs::create_dir(&destination).unwrap();
        let (sender, cancel) = watch::channel(false);
        let ranges = vec![
            ClipRange {
                start: 5.125,
                end: 6.700,
            },
            ClipRange {
                start: 1.124,
                end: 2.750,
            },
        ];
        let audio = AudioOptions {
            track: 2,
            format: "editingWav".into(),
            bitrate: 192,
            audio_quality: None,
            loudness: None,
        };
        let opts = |audio| ExportOptions {
            destination: &destination,
            content: Content::Audio(audio),
            subtitles: false,
            transcription: None,
            embedded_subtitle: None,
            ffmpeg,
            ffprobe,
        };
        let report = export(
            &source,
            ranges.clone(),
            opts(&audio),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(report.paths.len(), 2);
        let probe = |path: &Path| -> Value {
            let output = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_format",
                    "-show_streams",
                    "-of",
                    "json",
                ])
                .arg(path)
                .output()
                .unwrap();
            assert!(output.status.success());
            serde_json::from_slice(&output.stdout).unwrap()
        };
        for (index, (path, range)) in report.paths.iter().zip(&ranges).enumerate() {
            assert!(path.ends_with(format!("采访 - 片段 {:03}.wav", index + 1)));
            let media = probe(path);
            assert_eq!(media["streams"].as_array().unwrap().len(), 1);
            let track = &media["streams"][0];
            assert_eq!(track["codec_name"], "pcm_s24le");
            assert_eq!(track["sample_rate"], "48000");
            let seconds = |value: &Value| value.as_str().unwrap().parse::<f64>().unwrap();
            let duration = seconds(&media["format"]["duration"]);
            assert!(
                (range.end - range.start - duration).abs() < 0.003,
                "{media}"
            );
            let waveform = run(ffmpeg, |command| {
                command
                    .arg("-i")
                    .arg(path)
                    .args(["-c:a", "pcm_s16le", "-f", "s16le", "-"]);
            });
            let changes = waveform
                .chunks_exact(2)
                .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
                .collect::<Vec<_>>()
                .windows(2)
                .filter(|pair| pair[0] <= 0 && pair[1] > 0)
                .count();
            assert!((changes as f64 / duration - 880.0).abs() < 3.0);
        }

        let captions = root.path().join("采访 - 转写.lrc");
        fs::write(&captions, "[00:05.00]从这里开始\n[00:05.78]\n").unwrap();
        let aligned = export(
            &source,
            ranges.clone(),
            ExportOptions {
                transcription: Some(&captions),
                ..opts(&audio)
            },
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(aligned.paths.len(), 2);
        assert_eq!(aligned.results[0].subtitles, ["采访 - 片段 001.srt"]);
        let text = fs::read_to_string(aligned.paths[0].with_extension("srt")).unwrap();
        assert!(text.contains("00:00:00,000 --> 00:00:00,655\n从这里开始"));
        assert!(!aligned.results[0].transcription_missing);
        assert!(aligned.results[1].subtitles.is_empty());
        assert!(aligned.results[1].transcription_missing);
        assert!(!aligned.paths[1].with_extension("srt").exists());

        let source_encoding = AudioOptions {
            format: "original".into(),
            ..audio
        };
        let copied = export(
            &source,
            vec![ranges[0]],
            opts(&source_encoding),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        let raw = |path: &Path, index: &str| {
            run(ffmpeg, |command| {
                command
                    .arg("-i")
                    .arg(path)
                    .args(["-map", index, "-c:a", "copy", "-f", "s24le", "-"]);
            })
        };
        let source_samples = raw(&source, "0:2");
        let cut_samples = raw(&copied.paths[0], "0:0");
        assert!(!cut_samples.is_empty());
        let expected_offset = (ranges[0].start * 48000.0).round() as usize * 3;
        assert!(
            source_samples[expected_offset.saturating_sub(4096)..expected_offset + 4096]
                .windows(180)
                .enumerate()
                .any(|(index, sample)| {
                    let start = expected_offset.saturating_sub(4096) + index;
                    start.is_multiple_of(3)
                        && sample == &cut_samples[..180]
                        && source_samples.get(start..start + cut_samples.len())
                            == Some(cut_samples.as_slice())
                })
        );
        let normalized = AudioOptions {
            format: "flac".into(),
            loudness: Some(Target::Broadcast),
            ..audio
        };
        let partial = export(
            &source,
            ranges.iter().rev().copied().collect(),
            opts(&normalized),
            cancel.clone(),
            |update| {
                if update.finished == 1 {
                    sender.send_replace(true);
                }
            },
        )
        .await
        .unwrap();
        assert!(partial.cancelled);
        assert_eq!(partial.paths.len(), 1);
        assert_eq!(fs::read_dir(partial.directory.unwrap()).unwrap().count(), 1);
        let report = Command::new(ffmpeg)
            .args(["-nostdin", "-v", "info", "-nostats", "-i"])
            .arg(&partial.paths[0])
            .args(["-af", "loudnorm=print_format=json", "-f", "null", "-"])
            .output()
            .unwrap();
        assert!(report.status.success());
        let log = String::from_utf8_lossy(&report.stderr);
        let json = log.rsplit_once('{').unwrap().1.split_once('}').unwrap().0;
        let measured: Value = serde_json::from_str(&format!("{{{json}}}")).unwrap();
        let loudness = measured["input_i"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!((loudness + 23.0).abs() < 0.65, "{measured}");
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[tokio::test]
    #[ignore = "requires the bundled FFmpeg and ffprobe"]
    async fn saves_ordered_local_clips_with_subtitles_and_keeps_partial_results() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, directory.join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let captions = directory.join("字幕.srt");
        fs::write(
            &captions,
            "1\n00:00:00,500 --> 00:00:01,500\n开场\n\n2\n00:00:02,000 --> 00:00:03,000\n蓝色\n",
        )
        .unwrap();
        let second = directory.join("另一轨.srt");
        fs::write(
            &second,
            "1\n00:00:02,000 --> 00:00:03,000\nSecond subtitle track\n",
        )
        .unwrap();
        let source = directory.join("讲座.mp4");
        run(ffmpeg, |command| {
            command
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=red:size=160x90:rate=10:duration=1",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=blue:size=160x90:rate=10:duration=3",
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
                .arg(&captions)
                .arg("-i")
                .arg(&second)
                .args([
                    "-filter_complex",
                    "[0:v][1:v]concat=n=2:v=1:a=0[v]",
                    "-map",
                    "[v]",
                    "-map",
                    "2:a",
                    "-map",
                    "3:a",
                    "-map",
                    "4:s",
                    "-map",
                    "5:s",
                    "-c:v",
                    "libx264",
                    "-g",
                    "20",
                    "-keyint_min",
                    "20",
                    "-sc_threshold",
                    "0",
                    "-bf",
                    "0",
                    "-c:a",
                    "aac",
                    "-metadata:s:a:0",
                    "language=zho",
                    "-metadata:s:a:1",
                    "language=eng",
                    "-metadata:s:s:0",
                    "language=zho",
                    "-c:s",
                    "mov_text",
                ])
                .arg(&source);
        });
        let original = fs::read(&source).unwrap();
        let destination = directory.join("另存目录");
        fs::create_dir(&destination).unwrap();
        let inputs = [
            ClipRange {
                start: 1.35,
                end: 2.25,
            },
            ClipRange {
                start: 0.4,
                end: 0.9,
            },
        ];
        let options = |format, subtitles| ExportOptions {
            destination: &destination,
            content: Content::Video(format),
            subtitles,
            transcription: None,
            embedded_subtitle: None,
            ffmpeg,
            ffprobe,
        };
        let (sender, cancel) = watch::channel(false);
        let result = export(
            &source,
            inputs.to_vec(),
            options(ExportFormat::Mp4, true),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(
            result.paths.len(),
            2,
            "{:?}",
            result
                .results
                .iter()
                .map(|entry| &entry.error)
                .collect::<Vec<_>>()
        );
        assert!(result.paths[0].ends_with("片段 001/讲座 - 片段 001.mp4"));
        assert!(result.paths[1].ends_with("片段 002/讲座 - 片段 002.mp4"));
        let blue = first_pixel(ffmpeg, &result.paths[0]);
        let red = first_pixel(ffmpeg, &result.paths[1]);
        assert!(blue[2] > 200 && blue[0] < 50, "{blue:?}");
        assert!(red[0] > 200 && red[2] < 50, "{red:?}");
        let info = history_merge::inspect_output(&result.paths[0], ffprobe)
            .await
            .unwrap();
        assert!((info.duration.unwrap() - 0.9).abs() <= 0.12);
        let audio = info
            .tracks
            .iter()
            .filter(|track| track.kind == "audio")
            .collect::<Vec<_>>();
        assert_eq!(
            audio
                .iter()
                .map(|track| track.language.as_deref())
                .collect::<Vec<_>>(),
            [Some("zho"), Some("eng")]
        );
        assert!(info.chapters.is_empty());
        let subtitle = result.paths[0]
            .parent()
            .unwrap()
            .join(&result.results[0].subtitles[0]);
        let text = fs::read_to_string(subtitle).unwrap();
        assert!(text.contains("00:00:00,000 --> 00:00:00,150\n开场"));
        assert!(text.contains("00:00:00,650 --> 00:00:00,900\n蓝色"));
        let caption = result.paths[1]
            .parent()
            .unwrap()
            .join(&result.results[1].subtitles[0]);
        assert!(fs::read_to_string(caption)
            .unwrap()
            .contains("00:00:00,100 --> 00:00:00,500\n开场"));

        let preview = subtitle_export::preview(&source, 4, ffmpeg, ffprobe)
            .await
            .unwrap();
        let selected = EmbeddedSubtitle {
            track: preview.selection,
            include: true,
        };
        let selected_options = || ExportOptions {
            embedded_subtitle: Some(selected),
            ..options(ExportFormat::Mp4, false)
        };
        let clipped = export(
            &source,
            inputs.to_vec(),
            selected_options(),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(clipped.results[0].subtitles, ["讲座 - 片段 001.srt"]);
        let text = fs::read_to_string(clipped.paths[0].with_extension("srt")).unwrap();
        assert!(text.contains("00:00:00,650 --> 00:00:00,900\nSecond subtitle track"));
        assert!(!text.contains("开场"));
        assert!(clipped.results[1].transcription_missing);
        assert!(!clipped.paths[1].with_extension("srt").exists());
        let copy = directory.join("已更换.mp4");
        fs::write(&copy, b"file replaced after preview").unwrap();
        assert!(export(
            &copy,
            vec![inputs[0]],
            selected_options(),
            cancel.clone(),
            |_| {}
        )
        .await
        .err()
        .unwrap()
        .contains("成品文件已变更"));

        let prores = export(
            &source,
            vec![inputs[0]],
            options(ExportFormat::Prores, false),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(prores.paths.len(), 1, "{:?}", prores.results[0].error);
        let info = history_merge::inspect_output(&prores.paths[0], ffprobe)
            .await
            .unwrap();
        assert_eq!(info.tracks[0].codec.as_deref(), Some("prores"));
        assert_eq!(info.tracks[1].codec.as_deref(), Some("pcm_s24le"));

        let fast = export(
            &source,
            vec![inputs[0]],
            options(ExportFormat::Mkv, false),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(fast.paths.len(), 1, "{:?}", fast.results[0].error);
        let red = first_pixel(ffmpeg, &fast.paths[0]);
        assert!(red[0] > 200 && red[2] < 50, "{red:?}");
        let info = history_merge::inspect_output(&fast.paths[0], ffprobe)
            .await
            .unwrap();
        assert_eq!(info.tracks[0].codec.as_deref(), Some("h264"));

        let hdr_source = directory.join("HDR.mkv");
        run(ffmpeg, |command| {
            command
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "color=blue:size=160x90:rate=10:duration=2",
                    "-c:v",
                    "libx265",
                    "-pix_fmt",
                    "yuv420p10le",
                    "-x265-params",
                    "log-level=error:pools=1:frame-threads=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc",
                ])
                .arg(&hdr_source);
        });
        let hdr_range = ClipRange {
            start: 0.0,
            end: 1.2,
        };
        let hdr = export(
            &hdr_source,
            vec![hdr_range],
            options(ExportFormat::Mkv, false),
            cancel.clone(),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(hdr.paths.len(), 1, "{:?}", hdr.results[0].error);
        let info = serde_json::to_value(
            history_merge::inspect_output(&hdr.paths[0], ffprobe)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(info["tracks"][0]["codec"], "hevc");
        assert_eq!(info["tracks"][0]["dynamicRange"], "HDR · PQ");
        assert!(export(
            &hdr_source,
            vec![hdr_range],
            options(ExportFormat::Mp4, false),
            cancel.clone(),
            |_| {}
        )
        .await
        .err()
        .unwrap()
        .contains("HDR 或透明通道"));

        let count = fs::read_dir(&destination).unwrap().count();
        assert!(export(
            &source,
            vec![ClipRange {
                start: 1.0,
                end: 5.0
            }],
            options(ExportFormat::Mp4, false),
            cancel.clone(),
            |_| {}
        )
        .await
        .err()
        .unwrap()
        .contains("超过了视频时长"));
        assert_eq!(fs::read_dir(&destination).unwrap().count(), count);
        let partial = export(
            &source,
            inputs.to_vec(),
            options(ExportFormat::Mp4, false),
            cancel,
            |update| {
                if update.finished == 1 {
                    sender.send_replace(true);
                }
            },
        )
        .await
        .unwrap();
        assert!(partial.cancelled);
        assert_eq!(partial.paths.len(), 1);
        assert!(partial.paths[0].is_file());
        assert_eq!(fs::read_dir(partial.directory.unwrap()).unwrap().count(), 1);
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}
