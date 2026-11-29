use crate::{
    batch_media::{self, Source},
    editing_video,
    engine::safe_component,
    history_merge,
    model::TranscriptionSource,
    output_inventory,
    queue::Queue,
    subtitle_attach,
    subtitle_translation::{self, Translator},
    transcription::{self, OutputFiles, OutputOptions, TranscriptionSettings},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use tokio::sync::watch;
use uuid::Uuid;

mod recovery;

#[derive(Serialize)]
pub(crate) struct Outcome {
    #[serde(flatten)]
    pub(crate) source: Source,
    pub(crate) output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) transcript: Option<String>,
    #[serde(rename = "outputIndex", skip_serializing_if = "Option::is_none")]
    pub(crate) output_index: Option<usize>,
    #[serde(rename = "transcriptIndex", skip_serializing_if = "Option::is_none")]
    pub(crate) transcript_index: Option<usize>,
    pub(crate) error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) directory: Option<String>,
    #[serde(skip)]
    pub(crate) files: Vec<PathBuf>,
    pub(crate) results: Vec<Outcome>,
    pub(crate) cancelled: bool,
}

impl Receipt {
    pub(crate) fn automatic_result(&self) -> crate::automatic_transcription::State {
        use crate::automatic_transcription::State;
        if self.cancelled {
            return State::Cancelled;
        }
        let mut failures = self.results.iter().filter_map(|row| row.error.as_deref());
        if let Some(error) = failures.next() {
            let count = 1 + failures.count();
            return State::Failed {
                error: if count == 1 {
                    error.to_owned()
                } else {
                    format!("{count} 个文件未转写。{error}")
                },
            };
        }
        State::Finished
    }
}

pub(crate) struct ExportOptions<'a> {
    pub(crate) destination: Option<&'a Path>,
    /// A saved-file count from an automatic download job. Manual exports leave it unset.
    pub(crate) automatic_completed: Option<usize>,
    pub(crate) manual_job: Option<ManualJob>,
    pub(crate) settings: &'a TranscriptionSettings,
    pub(crate) output: OutputOptions,
    pub(crate) video: Option<VideoMode>,
    pub(crate) translator: Option<&'a Translator>,
    pub(crate) audio_stream: Option<usize>,
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
    pub(crate) local: &'a HashMap<Uuid, PathBuf>,
}

#[derive(Clone, Copy)]
pub(crate) struct ManualJob {
    pub(crate) id: Uuid,
    pub(crate) completed: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VideoMode {
    Soft,
    #[serde(rename = "softMp4")]
    SoftMp4,
    Hard,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Stage {
    Inspect,
    Extract,
    #[serde(rename = "extractSubtitle")]
    ExtractSubtitle,
    Recognize,
    Translate,
    #[serde(rename = "renderCaptions")]
    RenderCaptions,
    Save,
}

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub(crate) finished: usize,
    pub(crate) total: usize,
    pub(crate) current: String,
    pub(crate) source: Source,
    pub(crate) stage: Stage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) percent: Option<u8>,
}

pub(crate) async fn export(
    queue: &Queue,
    sources: Vec<Source>,
    options: ExportOptions<'_>,
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress) + Sync,
) -> Result<Receipt, String> {
    let mut scratch = options
        .destination
        .filter(|_| options.manual_job.is_none())
        .map(|destination| {
            if !destination.is_absolute() || !destination.is_dir() {
                return Err("请选择本机的转写保存目录。");
            }
            tempfile::Builder::new()
                .prefix("批量转写-")
                .tempdir_in(destination)
                .map_err(|_| "无法创建批量转写文件夹。")
        })
        .transpose()?;
    let directory = scratch
        .as_ref()
        .map(|work| work.path().to_path_buf())
        .or_else(|| options.destination.map(Path::to_path_buf));
    let completed = options
        .manual_job
        .map(|job| job.completed)
        .or(options.automatic_completed)
        .unwrap_or_default();
    let total = completed + sources.len();
    let mut results = Vec::with_capacity(sources.len());
    let mut paths = Vec::new();
    for (index, source) in sources.into_iter().enumerate() {
        if *cancel.borrow() {
            break;
        }
        let finished = completed + results.len();
        let report = |stage, percent| {
            progress(Progress {
                finished,
                total,
                stage,
                percent,
                current: source.name().into(),
                source: source.clone(),
            })
        };
        report(Stage::Inspect, None);
        match export_one(
            queue,
            &source,
            index + 1,
            &options,
            directory.as_deref(),
            &mut cancel,
            &report,
        )
        .await
        {
            Ok(files) => {
                if let Some(work) = scratch.take() {
                    let _ = work.keep();
                }
                let output_index = paths.len();
                let transcript_index = files.transcript.as_ref().map(|_| output_index + 1);
                results.push(Outcome {
                    source,
                    output: Some(transcription::output_name(&files.primary)),
                    transcript: files.transcript.as_deref().map(transcription::output_name),
                    output_index: Some(output_index),
                    transcript_index,
                    error: None,
                });
                paths.push(files.primary);
                paths.extend(files.transcript);
            }
            Err(_) if *cancel.borrow() => break,
            Err(error) => results.push(Outcome {
                source,
                output: None,
                transcript: None,
                output_index: None,
                transcript_index: None,
                error: Some(error),
            }),
        }
    }
    Ok(Receipt {
        directory: directory
            .filter(|_| scratch.is_none())
            .map(|path| path.to_string_lossy().into_owned()),
        files: paths,
        results,
        cancelled: *cancel.borrow(),
    })
}

async fn export_one(
    queue: &Queue,
    source: &Source,
    position: usize,
    options: &ExportOptions<'_>,
    destination: Option<&Path>,
    cancel: &mut watch::Receiver<bool>,
    report: &(dyn Fn(Stage, Option<u8>) + Sync),
) -> Result<OutputFiles, String> {
    let path = batch_media::resolve(queue, source, options.local)?;
    let alongside = destination.is_none();
    let stamp = if alongside && matches!(source, Source::History { .. }) {
        std::fs::symlink_metadata(&path)
            .ok()
            .and_then(|info| crate::automatic_transcription::SourceStamp::from_metadata(&info))
    } else {
        None
    };
    let directory = destination
        .or_else(|| path.parent())
        .ok_or("找不到原文件夹。")?;
    let media = history_merge::inspect_output_cancellable(&path, options.ffprobe, cancel).await?;
    let (index, preferred_audio) = if let Some(index) = options.audio_stream {
        (index, Some(audio_position(&media, index)?))
    } else {
        let index = batch_media::default_audio(&media.tracks)
            .map(|track| track.index)
            .ok_or(match source {
                Source::History { .. } => "成品没有可转写的音轨。",
                Source::Local { .. } => "文件没有可转写的音轨。",
            })?;
        (index, None)
    };
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("成品");
    let stem = safe_component(stem);
    let bilingual = options.translator.is_some_and(Translator::is_bilingual);
    let base = if alongside {
        let label = if bilingual {
            "双语转写"
        } else if options.translator.is_some() {
            "中文转写"
        } else {
            "转写"
        };
        format!("{stem} - {label}")
    } else if bilingual {
        format!("{position:03} - {stem} - 双语转写")
    } else {
        format!("{position:03} - {stem}")
    };
    let video = media.tracks.iter().find(|track| track.kind == "video");
    let video_mode = options.video.filter(|_| video.is_some());
    let recode_soft_mp4 = matches!(video_mode, Some(VideoMode::SoftMp4))
        && editing_video::caption_mp4_needs_conversion(&path, options.ffprobe, cancel).await?;
    let single_step = video_mode.is_none() && options.translator.is_none();
    let whisper_progress = |stage| match stage {
        transcription::Step::Extract => report(Stage::Extract, None),
        transcription::Step::Recognize(percent) => report(Stage::Recognize, percent),
        transcription::Step::Save if single_step => report(Stage::Save, None),
        transcription::Step::Save => {}
    };
    if single_step && !alongside && options.manual_job.is_none() {
        return transcription::transcribe_with_progress(
            options.settings,
            options.ffmpeg,
            &path,
            &directory.join(&base),
            options.output,
            Some(index),
            cancel.clone(),
            Some(&whisper_progress),
        )
        .await;
    }
    if matches!(video_mode, Some(VideoMode::Hard)) {
        check_hard_subtitle_picture(&media)?;
    }
    let scratch = tempfile::Builder::new()
        .prefix(".quickdownload-caption-")
        .tempdir_in(directory)
        .map_err(|_| "无法创建字幕暂存目录。")?;
    let recovery_for_source =
        || recovery::Draft::for_source(queue.tools.data_dir(), &path, index, options.settings);
    let recovery = recovery_for_source();
    let original = scratch.path().join("recognized.srt");
    let restored = recovery
        .as_ref()
        .is_some_and(|draft| draft.restore(&original));
    if !restored {
        transcription::transcribe_with_progress(
            options.settings,
            options.ffmpeg,
            &path,
            &scratch.path().join("recognized"),
            OutputOptions {
                format: transcription::Format::Srt,
                include_transcript: false,
            },
            Some(index),
            cancel.clone(),
            Some(&whisper_progress),
        )
        .await?;
    }
    let captions = scratch.path().join("caption.srt");
    if let Some(translator) = options.translator {
        let cached = restored
            || recovery
                .as_ref()
                .is_some_and(|draft| draft.save(&original).is_ok());
        report(Stage::Translate, Some(0));
        if let Err(error) = translator
            .translate(&original, &captions, cancel, |percent| {
                report(Stage::Translate, Some(percent))
            })
            .await
        {
            return Err(if cached {
                format!("{error} 已在本机保留语音识别结果，重试时可继续翻译。")
            } else {
                error
            });
        }
    } else {
        tokio::fs::rename(&original, &captions)
            .await
            .map_err(|_| "无法保存转写字幕。")?;
    }
    if !matches!(video_mode, Some(VideoMode::Hard)) {
        report(Stage::Save, None);
    }
    let (draft, name) = match video_mode {
        Some(VideoMode::Soft | VideoMode::SoftMp4) => {
            let container = if matches!(video_mode, Some(VideoMode::SoftMp4)) {
                subtitle_attach::Container::Mp4
            } else {
                subtitle_attach::Container::Mkv
            };
            let extension = container.extension();
            let output = scratch.path().join(format!("video.{extension}"));
            let (language, title) = if bilingual {
                ("mul", "中外双语")
            } else if options.translator.is_some() {
                ("zho", "简体中文")
            } else {
                match options.settings.language {
                    transcription::Language::Zh => ("zho", "语音转写"),
                    transcription::Language::En => ("eng", "语音转写"),
                    transcription::Language::Auto => ("und", "语音转写"),
                }
            };
            attach_soft_subtitles(
                &path,
                &output,
                subtitle_attach::Track {
                    path: captions.clone(),
                    language: language.into(),
                    title: title.into(),
                    offset_millis: 0,
                },
                container,
                recode_soft_mp4,
                preferred_audio,
                (options.ffmpeg, options.ffprobe),
                cancel,
            )
            .await?;
            (output, format!("{base} - 软字幕.{extension}"))
        }
        Some(VideoMode::Hard) => {
            let output = scratch.path().join("video.mp4");
            render_hard_subtitles(
                &path,
                &output,
                "caption.srt",
                &media,
                preferred_audio,
                queue.tools.bundled_caption_font(),
                (options.ffmpeg, options.ffprobe),
                cancel,
                &|percent| report(Stage::RenderCaptions, percent),
            )
            .await?;
            report(Stage::Save, None);
            (output, format!("{base} - 硬字幕.mp4"))
        }
        None => {
            let format = options.output.format;
            let draft =
                transcription::convert_srt(&captions, format, options.ffmpeg, cancel).await?;
            (draft, format!("{base}.{}", format.extension()))
        }
    };
    let draft_text = if options.output.include_transcript
        && (video_mode.is_some() || !matches!(options.output.format, transcription::Format::Txt))
    {
        let text = subtitle_translation::plain_text(&captions).await?;
        let path = scratch.path().join("transcript.txt");
        tokio::fs::write(&path, text)
            .await
            .map_err(|_| "无法保存纯文字稿。")?;
        Some(path)
    } else {
        None
    };
    history_merge::check_cancel(cancel)?;
    if restored && recovery != recovery_for_source() {
        return Err("原文件或识别设置已变更，请重新提交转写。".into());
    }
    let primary = publish(draft, &directory.join(name))?;
    let transcript = draft_text
        .map(|draft| publish(draft, &directory.join(format!("{base}.txt"))))
        .transpose();
    let transcript = match transcript {
        Ok(path) => path,
        Err(error) => {
            let _ = tokio::fs::remove_file(&primary).await;
            return Err(error);
        }
    };
    let mut paths = vec![primary.as_path()];
    paths.extend(transcript.as_deref());
    let manual_id = options.manual_job.map(|job| job.id);
    let saved = match (alongside, source, manual_id) {
        (true, Source::History { task_id, name }, _) => queue.record_transcription_files(
            task_id,
            TranscriptionSource {
                name: name.clone(),
                stamp,
                audio_stream: options.audio_stream,
            },
            &path,
            &paths,
            options.automatic_completed.is_some(),
            manual_id,
        ),
        (_, _, Some(id)) => queue.checkpoint_manual_transcription_file(id, source, &paths),
        _ => Ok(()),
    };
    if let Err(error) = saved {
        for path in paths {
            let _ = tokio::fs::remove_file(path).await;
        }
        return Err(error);
    }
    if options.translator.is_some() {
        if let Some(draft) = recovery {
            draft.remove();
        }
    }
    Ok(OutputFiles {
        primary,
        transcript,
    })
}

fn publish(draft: PathBuf, desired: &Path) -> Result<PathBuf, String> {
    let mut staged =
        tempfile::TempPath::try_from_path(draft).map_err(|_| "找不到转写暂存文件。")?;
    let stem = desired
        .file_stem()
        .and_then(|part| part.to_str())
        .ok_or("转写文件名无效。")?;
    let extension = desired
        .extension()
        .and_then(|part| part.to_str())
        .ok_or("转写文件格式无效。")?;
    for number in 1..=1000 {
        let path = if number == 1 {
            desired.to_path_buf()
        } else {
            desired.with_file_name(format!("{stem} ({number}).{extension}"))
        };
        match staged.persist_noclobber(&path) {
            Ok(()) => return Ok(path),
            Err(failure) if failure.error.kind() == std::io::ErrorKind::AlreadyExists => {
                staged = failure.path
            }
            Err(failure) => return Err(format!("无法保存转写成品。{}", failure.error)),
        }
    }
    Err("同名转写版本过多，无法保存成品。".into())
}

fn check_hard_subtitle_picture(media: &history_merge::OutputMedia) -> Result<(), String> {
    let video = media
        .tracks
        .iter()
        .find(|track| track.kind == "video")
        .ok_or("成品没有可用的视频轨道。")?;
    if matches!(video.dynamic_range, Some("HDR · PQ" | "HDR · HLG")) {
        return Err("这段 HDR 视频请选软字幕视频，以保留原始画面。".into());
    }
    Ok(())
}

fn audio_position(media: &history_merge::OutputMedia, stream_index: usize) -> Result<usize, String> {
    media
        .tracks
        .iter()
        .filter(|track| track.kind == "audio")
        .position(|track| track.index == stream_index)
        .ok_or_else(|| "选中的音轨已变更，请重新选择文件和音轨。".into())
}

async fn render_hard_subtitles(
    source: &Path,
    output: &Path,
    caption: &str,
    media: &history_merge::OutputMedia,
    preferred_audio: Option<usize>,
    font: Option<&Path>,
    (ffmpeg, ffprobe): (&Path, &Path),
    cancel: &mut watch::Receiver<bool>,
    progress: &(dyn Fn(Option<u8>) + Sync),
) -> Result<(), String> {
    let directory = output.parent().ok_or("无法定位硬字幕暂存目录。")?;
    let mut filter = format!("pad=ceil(iw/2)*2:ceil(ih/2)*2,subtitles={caption}");
    if let Some(font) = font {
        let fonts = directory.join("fonts");
        tokio::fs::create_dir(&fonts)
            .await
            .map_err(|_| "无法创建字幕字体暂存目录。")?;
        tokio::fs::copy(font, fonts.join("caption.otf"))
            .await
            .map_err(|_| "无法载入硬字幕字体。")?;
        filter.push_str(":fontsdir=fonts");
        if caption != "caption.ass" {
            filter.push_str(":force_style=FontName=Noto Sans CJK SC");
        }
    }
    let mut command = history_merge::ffmpeg_render_command(ffmpeg);
    command.current_dir(directory);
    history_merge::local_input(&mut command, source);
    command.args(["-map", "0:V:0"]);
    history_merge::map_audio_for_playback(&mut command, &media.tracks, preferred_audio)?;
    command
        .args([
            "-map_chapters",
            "0",
            "-vf",
            &filter,
            "-c:v",
            "libx264",
            "-preset",
            "fast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ])
        .arg(output);
    history_merge::run_render(
        command,
        cancel,
        "无法生成硬字幕视频。可以试试软字幕视频。",
        media.duration,
        progress,
    )
    .await?;
    if preferred_audio.is_some() {
        let rendered = history_merge::inspect_output_cancellable(output, ffprobe, cancel).await?;
        let audio_count = media.tracks.iter().filter(|track| track.kind == "audio").count();
        history_merge::check_default_playback_audio(&rendered, audio_count)?;
    }
    Ok(())
}

pub(crate) async fn attach_soft_subtitles(
    source: &Path,
    output: &Path,
    captions: subtitle_attach::Track,
    container: subtitle_attach::Container,
    recode: bool,
    preferred_audio: Option<usize>,
    (ffmpeg, ffprobe): (&Path, &Path),
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let compatible_source = output.with_file_name("compatible.mp4");
    let source = if recode {
        editing_video::export(
            source,
            &compatible_source,
            editing_video::ExportFormat::Mp4,
            ffmpeg,
            ffprobe,
            cancel,
        )
        .await?;
        &compatible_source
    } else {
        source
    };
    subtitle_attach::attach(
        source,
        output,
        vec![captions],
        subtitle_attach::Options {
            container,
            keep_subtitles: true,
            default_track: Some(0),
            preferred_audio,
        },
        ffmpeg,
        ffprobe,
        cancel,
    )
    .await
}

pub(crate) async fn compatible_playback_copy(
    queue: &Queue,
    id: &str,
    name: &str,
    source: &Path,
    ffmpeg: &Path,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let parent = source.parent().ok_or("无法定位原软字幕视频。")?;
    let stamp = std::fs::symlink_metadata(source)
        .ok()
        .and_then(|info| crate::automatic_transcription::SourceStamp::from_metadata(&info));
    if editing_video::playback_recommendation(source, ffprobe, true).await
        != Some(editing_video::PlaybackRecommendation::SaveSubtitleCopy)
    {
        return Err("无法保留这份软字幕视频的全部轨道。请打开原文件。".into());
    }
    let scratch = tempfile::Builder::new()
        .prefix(".quickdownload-caption-")
        .tempdir_in(parent)
        .map_err(|_| "无法在原文件夹创建软字幕副本。")?;
    let draft = scratch.path().join("video.mp4");
    editing_video::export(
        source,
        &draft,
        editing_video::ExportFormat::Mp4,
        ffmpeg,
        ffprobe,
        cancel,
    )
    .await?;
    history_merge::check_cancel(cancel)?;
    let output = publish(draft, &source.with_extension("mp4"))?;
    if let Err(error) = queue.record_transcription_files(
        id,
        TranscriptionSource {
            name: name.into(),
            stamp,
            audio_stream: None,
        },
        source,
        &[&output],
        false,
        None,
    ) {
        let _ = tokio::fs::remove_file(&output).await;
        return Err(error);
    }
    Ok(output)
}

pub(crate) async fn video_from_saved_subtitle(
    queue: &Queue,
    source: &Source,
    subtitle: &str,
    mode: VideoMode,
    tools: (&Path, &Path),
    cancel: &mut watch::Receiver<bool>,
    manual_job: Option<Uuid>,
    progress: impl Fn(Progress) + Sync,
) -> Result<PathBuf, String> {
    use crate::automatic_transcription::SourceStamp;
    let Source::History {
        task_id,
        name: original,
    } = source
    else {
        return Err("请选择与转写字幕关联的原视频。".into());
    };
    let report = |stage, percent| {
        progress(Progress {
            finished: 0,
            total: 1,
            current: original.clone(),
            source: source.clone(),
            stage,
            percent,
        })
    };
    const CHANGED: &str = "原视频或字幕已变更。请刷新转写版本。";
    let stamp = |path: &Path| {
        std::fs::symlink_metadata(path)
            .ok()
            .filter(|info| info.is_file())
            .and_then(|info| SourceStamp::from_metadata(&info))
            .ok_or(CHANGED)
    };
    let verify = || {
        let task = queue.finished_task(task_id)?;
        let source = output_inventory::transcription_clip_source(&task, subtitle, original)?;
        if output_inventory::video_file(&task, original)? != source {
            return Err(CHANGED.into());
        }
        let caption = output_inventory::file(&task, subtitle)?;
        subtitle_attach::file_name(&caption)?;
        if source.parent() != caption.parent() {
            return Err(CHANGED.into());
        }
        let stamps = (stamp(&source)?, stamp(&caption)?);
        let audio_stream = task
            .transcription_sources
            .get(subtitle)
            .and_then(|origin| origin.audio_stream);
        Ok::<_, String>((source, caption, stamps, audio_stream))
    };
    history_merge::check_cancel(cancel)?;
    report(Stage::Inspect, None);
    let input = verify()?;
    let (source, caption, (source_stamp, _), audio_stream) = &input;
    let parent = source.parent().ok_or("无法定位原视频文件夹。")?;
    let name = caption
        .file_stem()
        .and_then(|part| part.to_str())
        .ok_or("转写字幕文件名无效。")?;
    let name = crate::engine::safe_component_limited(name, 180);
    let (extension, label) = match mode {
        VideoMode::Soft => ("mkv", "软字幕"),
        VideoMode::SoftMp4 => ("mp4", "软字幕"),
        VideoMode::Hard => ("mp4", "硬字幕"),
    };
    let scratch = tempfile::Builder::new()
        .prefix(".quickdownload-caption-")
        .tempdir_in(parent)
        .map_err(|_| "无法在原文件夹准备字幕视频。")?;
    let draft = scratch.path().join(format!("video.{extension}"));
    let track = subtitle_attach::Track {
        path: caption.clone(),
        language: "und".into(),
        title: "转写字幕".into(),
        offset_millis: 0,
    };
    if matches!(mode, VideoMode::Hard) {
        let media = history_merge::inspect_output_cancellable(source, tools.1, cancel).await?;
        let preferred_audio = audio_stream.map(|index| audio_position(&media, index)).transpose()?;
        check_hard_subtitle_picture(&media)?;
        let caption =
            subtitle_attach::prepare_for_render(track, scratch.path(), tools.1, cancel).await?;
        render_hard_subtitles(
            source,
            &draft,
            caption,
            &media,
            preferred_audio,
            queue.tools.bundled_caption_font(),
            tools,
            cancel,
            &|percent| report(Stage::RenderCaptions, percent),
        )
        .await?;
    } else {
        report(Stage::Save, None);
        let container = if matches!(mode, VideoMode::Soft) {
            subtitle_attach::Container::Mkv
        } else {
            subtitle_attach::Container::Mp4
        };
        let recode = container == subtitle_attach::Container::Mp4
            && editing_video::caption_mp4_needs_conversion(source, tools.1, cancel).await?;
        let preferred_audio = if let Some(index) = audio_stream {
            let media = history_merge::inspect_output_cancellable(source, tools.1, cancel).await?;
            Some(audio_position(&media, *index)?)
        } else {
            None
        };
        attach_soft_subtitles(
            source,
            &draft,
            track,
            container,
            recode,
            preferred_audio,
            tools,
            cancel,
        )
        .await?;
    }
    if input != verify()? {
        return Err(CHANGED.into());
    }
    history_merge::check_cancel(cancel)?;
    if matches!(mode, VideoMode::Hard) {
        report(Stage::Save, None);
    }
    let output = publish(draft, &parent.join(format!("{name} - {label}.{extension}")))?;
    if let Err(error) = queue.record_transcription_files(
        task_id,
        TranscriptionSource {
            name: original.clone(),
            stamp: Some(*source_stamp),
            audio_stream: *audio_stream,
        },
        source,
        &[&output],
        false,
        manual_job,
    ) {
        let _ = tokio::fs::remove_file(&output).await;
        return Err(error);
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch_media::{discover_local, validate_sources};
    use crate::{engine::Tools, model::Settings, transcription::Language};
    use std::fs;
    use std::process::Command;

    #[test]
    fn local_selection_deduplicates_paths_and_skips_unreadable_files_and_playlists() {
        let work = tempfile::tempdir().unwrap();
        let audio = work.path().join("采访.MP3");
        let bad = work.path().join("missing.wav");
        let playlist = work.path().join("streams.m3u8");
        fs::write(&audio, b"audio fixture").unwrap();
        fs::write(&playlist, b"#EXTM3U").unwrap();
        let (plan, local) = discover_local(vec![audio.clone(), audio, bad, playlist]).unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(plan.warnings.len(), 2);
        let view = serde_json::to_value(&plan.files[0]).unwrap();
        assert_eq!(view["name"], "采访.MP3");
        assert!(view.get("path").is_none());
        let source: Source = serde_json::from_value(view.clone()).unwrap();
        assert!(matches!(source, Source::Local { local_id, .. } if local.contains_key(&local_id)));
        let duplicate: Source = serde_json::from_value(view).unwrap();
        assert!(validate_sources(&[source, duplicate]).is_err());
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and tests/run_media_smoke.py"]
    fn bilingual_outputs_keep_original_and_timing() {
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let root = work.path().canonicalize().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.join("cache"));
            assert!(tools.bundled_caption_font().is_some());
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let queue = Queue::open(
                &root.join("queue.sqlite3"),
                Settings {
                    destination: root.to_string_lossy().into_owned(),
                    concurrency: 1,
                    folder_by: Default::default(),
                    connection: Default::default(),
                    transcription: Default::default(),
                },
                tools.clone(),
            )
            .unwrap();
            let video = root.join("采访.mp4");
            let fixture = Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=640x360:rate=25",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=44100:cl=mono",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:sample_rate=44100",
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:a:0",
                    "-map",
                    "2:a:0",
                    "-t",
                    "4",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac",
                    "-disposition:a:0",
                    "default",
                    "-disposition:a:1",
                    "0",
                    "-metadata:s:a:0",
                    "language=jpn",
                    "-metadata:s:a:1",
                    "language=eng",
                ])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                fixture.status.success(),
                "{}",
                String::from_utf8_lossy(&fixture.stderr)
            );
            let original_video = fs::read(&video).unwrap();
            let executable = root.join("whisper-fixture");
            let model = root.join("model-fixture");
            fs::write(&executable, b"cached test input").unwrap();
            fs::write(&model, b"cached test input").unwrap();
            let settings = TranscriptionSettings {
                executable: Some(executable.to_string_lossy().into_owned()),
                model: Some(model.to_string_lossy().into_owned()),
                language: Language::En,
                ..Default::default()
            };
            let original = root.join("recognized.srt");
            fs::write(&original, "1\n00:00:01,150 --> 00:00:02,500\nHello.\n\n2\n00:00:02,750 --> 00:00:03,800\n已经是中文。\n").unwrap();
            let expected_srt = "1\n00:00:01,150 --> 00:00:02,500\n你好。\nHello.\n\n2\n00:00:02,750 --> 00:00:03,800\n已经是中文。\n\n";
            let endpoint = std::env::var("QD_TEST_BASE_URL").unwrap() + "/caption-fixture";
            let translator = Translator::for_test(endpoint).with_bilingual(true);
            let (_stop, cancel) = watch::channel(false);
            let media = history_merge::inspect_output(&video, ffprobe).await.unwrap();
            assert_eq!(batch_media::default_audio(&media.tracks).unwrap().index, 1);
            let audio_stream = media
                .tracks
                .iter()
                .find(|track| track.kind == "audio" && track.language.as_deref() == Some("eng"))
                .unwrap()
                .index;
            assert_eq!(audio_stream, 2);
            let draft = recovery::Draft::for_source(tools.data_dir(), &video, audio_stream, &settings)
                .unwrap();
            let check_audio = |media: &history_merge::OutputMedia| {
                let audio: Vec<_> = media
                    .tracks
                    .iter()
                    .filter(|track| track.kind == "audio")
                    .map(|track| (track.language.as_deref(), track.default))
                    .collect();
                assert_eq!(audio, [(Some("eng"), true), (Some("jpn"), false)]);
            };
            for (format, video_mode, suffix) in [
                (transcription::Format::Srt, None, ".srt"),
                (transcription::Format::Vtt, None, ".vtt"),
                (transcription::Format::Ass, None, ".ass"),
                (transcription::Format::Lrc, None, ".lrc"),
                (transcription::Format::Txt, None, ".txt"),
                (
                    transcription::Format::Srt,
                    Some(VideoMode::Soft),
                    " - 软字幕.mkv",
                ),
                (
                    transcription::Format::Srt,
                    Some(VideoMode::SoftMp4),
                    " - 软字幕.mp4",
                ),
                (
                    transcription::Format::Srt,
                    Some(VideoMode::Hard),
                    " - 硬字幕.mp4",
                ),
            ] {
                draft.save(&original).unwrap();
                let (plan, local) = discover_local(vec![video.clone()]).unwrap();
                let sources: Vec<_> = plan.files.into_iter().map(|file| file.source).collect();
                let options = || ExportOptions {
                    destination: None,
                    automatic_completed: None,
                    manual_job: None,
                    settings: &settings,
                    output: OutputOptions {
                        format,
                        include_transcript: false,
                    },
                    video: video_mode,
                    translator: Some(&translator),
                    audio_stream: Some(audio_stream),
                    ffmpeg,
                    ffprobe,
                    local: &local,
                };
                let output = root.join(format!("采访 - 双语转写{suffix}"));
                if matches!(video_mode, Some(VideoMode::Hard)) {
                    let (stop, receiver) = watch::channel(false);
                    let interrupted =
                        export(&queue, sources.clone(), options(), receiver, |progress| {
                            if progress.stage == Stage::RenderCaptions
                                && progress.percent.is_some_and(|value| value > 0)
                            {
                                let _ = stop.send(true);
                            }
                        })
                        .await
                        .unwrap();
                    assert!(interrupted.cancelled);
                    assert!(interrupted.files.is_empty());
                    assert!(!output.exists());
                    assert!(!fs::read_dir(&root).unwrap().flatten().any(|file| {
                        file.file_name()
                            .to_string_lossy()
                            .starts_with(".quickdownload-caption-")
                    }));
                }
                let stages = std::sync::Mutex::new(Vec::new());
                let result = export(&queue, sources, options(), cancel.clone(), |progress| {
                    stages
                        .lock()
                        .unwrap()
                        .push((progress.stage, progress.percent))
                })
                .await
                .unwrap();
                assert_eq!(
                    result.files.as_slice(),
                    std::slice::from_ref(&output),
                    "{:?}",
                    result.results[0].error
                );
                assert!(!draft.restore(&root.join("already-saved.srt")));
                if let Some(mode) = video_mode {
                    let media = history_merge::inspect_output(&output, ffprobe)
                        .await
                        .unwrap();
                    check_audio(&media);
                    let caption = media.tracks.iter().find(|track| track.kind == "subtitle");
                    if matches!(mode, VideoMode::Hard) {
                        assert!(caption.is_none());
                        let stages = stages.into_inner().unwrap();
                        assert!(stages.contains(&(Stage::RenderCaptions, Some(0))));
                        assert!(stages.contains(&(Stage::RenderCaptions, Some(99))));
                        assert_eq!(stages.last(), Some(&(Stage::Save, None)));
                        let white_pixels = |time| {
                            let frame = Command::new(ffmpeg)
                                .args(["-v", "error", "-ss", time, "-i"])
                                .arg(&output)
                                .args([
                                    "-map",
                                    "0:v:0",
                                    "-frames:v",
                                    "1",
                                    "-pix_fmt",
                                    "gray",
                                    "-threads:v",
                                    "1",
                                    "-f",
                                    "rawvideo",
                                    "-",
                                ])
                                .output()
                                .unwrap();
                            assert!(
                                frame.status.success(),
                                "{}",
                                String::from_utf8_lossy(&frame.stderr)
                            );
                            assert_eq!(frame.stdout.len(), 640 * 360);
                            frame.stdout.iter().filter(|&&pixel| pixel > 170).count()
                        };
                        assert_eq!(white_pixels("0.5"), 0);
                        assert!(
                            white_pixels("3.1") > 50,
                            "Chinese subtitles are missing from the video frame"
                        );
                        continue;
                    }
                    assert_eq!(caption.unwrap().language.as_deref(), Some("mul"));
                    let extracted = Command::new(ffmpeg)
                        .args(["-v", "error", "-i"])
                        .arg(&output)
                        .args(["-map", "0:s:0", "-f", "srt", "-"])
                        .output()
                        .unwrap();
                    assert!(extracted.status.success());
                    assert_eq!(
                        String::from_utf8(extracted.stdout).unwrap().trim(),
                        expected_srt.trim()
                    );
                } else {
                    let contents = fs::read_to_string(output).unwrap();
                    assert!(
                        contents.contains("你好。") && contents.contains("Hello."),
                        "{contents}"
                    );
                    assert_eq!(contents.matches("已经是中文。").count(), 1, "{contents}");
                    if matches!(format, transcription::Format::Srt) {
                        assert_eq!(contents, expected_srt);
                    }
                }
            }
            let mixed = root.join("混合编码音轨.mkv");
            let made = Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&video)
                .args(["-map", "0", "-c", "copy", "-c:a:0", "flac"])
                .arg(&mixed)
                .output()
                .unwrap();
            assert!(
                made.status.success(),
                "{}",
                String::from_utf8_lossy(&made.stderr)
            );
            let mut cancel = cancel.clone();
            assert!(
                editing_video::caption_mp4_needs_conversion(&mixed, ffprobe, &mut cancel)
                    .await
                    .unwrap()
            );
            for (container, recode) in [
                (subtitle_attach::Container::Mkv, false),
                (subtitle_attach::Container::Mp4, true),
            ] {
                let output = root.join(format!("混合编码成品.{}", container.extension()));
                attach_soft_subtitles(
                    &mixed,
                    &output,
                    subtitle_attach::Track {
                        path: original.clone(),
                        language: "eng".into(),
                        title: "语音转写".into(),
                        offset_millis: 0,
                    },
                    container,
                    recode,
                    Some(1),
                    (ffmpeg, ffprobe),
                    &mut cancel,
                )
                .await
                .unwrap();
                let media = history_merge::inspect_output(&output, ffprobe).await.unwrap();
                check_audio(&media);
            }
            assert_eq!(fs::read(video).unwrap(), original_video);
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg, a Whisper model and a speech fixture"]
    fn local_audio_and_video_generate_subtitles_without_download_tasks() {
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let required = |key| std::env::var(key).expect(key);
            let resources = PathBuf::from(required("QD_TEST_RESOURCES"));
            let tools = Tools::discover(&resources, work.path().join("cache"));
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let queue = Queue::open(
                &work.path().join("queue.sqlite3"),
                Settings {
                    destination: work.path().to_string_lossy().into_owned(),
                    concurrency: 2,
                    folder_by: Default::default(),
                    connection: Default::default(),
                    transcription: Default::default(),
                },
                tools.clone(),
            )
            .unwrap();
            let fixture = required("QD_WHISPER_TEST_AUDIO");
            let audio = work.path().join("采访.mp3");
            let video = work.path().join("采访.mp4");
            fs::copy(&fixture, &audio).unwrap();
            let seeded = Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=320x180:r=10:d=5",
                    "-i",
                ])
                .arg(&fixture)
                .args(["-c:v", "libx264", "-c:a", "aac", "-shortest"])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                seeded.status.success(),
                "{}",
                String::from_utf8_lossy(&seeded.stderr)
            );
            let original_audio = fs::read(&audio).unwrap();
            let original_video = fs::read(&video).unwrap();
            let moved = work.path().join("移动前.mp3");
            fs::copy(&audio, &moved).unwrap();
            let (discovery, local) =
                discover_local(vec![audio.clone(), moved.clone(), video.clone()]).unwrap();
            fs::rename(&moved, work.path().join("移动后.mp3")).unwrap();
            let sources = discovery
                .files
                .into_iter()
                .map(|file| file.source)
                .collect();
            let (_sender, cancel) = watch::channel(false);
            let settings = TranscriptionSettings {
                executable: Some(required("QD_WHISPER_TEST_CLI")),
                model: Some(required("QD_WHISPER_TEST_MODEL")),
                language: Language::En,
                ..Default::default()
            };
            let options = ExportOptions {
                destination: Some(work.path()),
                automatic_completed: None,
                manual_job: None,
                settings: &settings,
                output: OutputOptions {
                    format: transcription::Format::Vtt,
                    include_transcript: true,
                },
                video: None,
                translator: None,
                audio_stream: None,
                ffmpeg,
                ffprobe,
                local: &local,
            };
            let receipt = export(
                &queue,
                sources,
                ExportOptions { ..options },
                cancel.clone(),
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(
                receipt.results[1].error.as_deref(),
                Some("所选文件已移动或无法读取，请重新选择。")
            );
            assert_eq!(receipt.results[0].output.as_deref(), Some("001 - 采访.vtt"));
            assert_eq!(receipt.results[2].output.as_deref(), Some("003 - 采访.vtt"));
            assert_eq!(
                receipt.results[0].transcript.as_deref(),
                Some("001 - 采访.txt")
            );
            assert!(receipt.results[1].transcript.is_none());
            assert_eq!(
                receipt.results[2].transcript.as_deref(),
                Some("003 - 采访.txt")
            );
            let directory = PathBuf::from(receipt.directory.unwrap());
            for file in ["001 - 采访.vtt", "003 - 采访.vtt"] {
                let text = fs::read_to_string(directory.join(file)).unwrap();
                assert!(text.starts_with("WEBVTT"));
                assert!(
                    text.to_lowercase().replace('-', "").contains("subtitle"),
                    "{text}"
                );
            }
            for file in ["001 - 采访.txt", "003 - 采访.txt"] {
                let text = fs::read_to_string(directory.join(file)).unwrap();
                assert!(!text.contains(" --> "), "{text}");
                assert!(
                    text.to_lowercase().replace('-', "").contains("subtitle"),
                    "{text}"
                );
            }
            assert_eq!(fs::read_dir(&directory).unwrap().count(), 4);
            if let Ok(endpoint) = std::env::var("QD_TEST_DEEPSEEK_ENDPOINT") {
                let translator = Translator::for_test(endpoint);
                let unavailable =
                    Translator::for_test("http://127.0.0.1:0/chat/completions".into());
                let (plan, local) = discover_local(vec![video.clone()]).unwrap();
                let failure = export(
                    &queue,
                    plan.files.into_iter().map(|file| file.source).collect(),
                    ExportOptions {
                        translator: Some(&unavailable),
                        local: &local,
                        ..options
                    },
                    cancel.clone(),
                    |_| {},
                )
                .await
                .unwrap();
                assert!(failure.files.is_empty());
                assert!(failure.results[0]
                    .error
                    .as_deref()
                    .unwrap()
                    .contains("已在本机保留语音识别结果"));
                let cache = queue.tools.data_dir().join("transcription-recovery");
                let original = fs::read_dir(&cache)
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
                let original_srt = fs::read_to_string(original).unwrap();
                let timeline = |contents: &str| {
                    contents
                        .lines()
                        .filter(|line| line.contains(" --> "))
                        .map(str::to_owned)
                        .collect::<Vec<_>>()
                };
                assert!(!timeline(&original_srt).is_empty());
                let (plan, local) = discover_local(vec![video.clone()]).unwrap();
                let stages = std::sync::Mutex::new(Vec::new());
                let keep_original = export(
                    &queue,
                    plan.files.into_iter().map(|file| file.source).collect(),
                    ExportOptions {
                        destination: None,
                        output: OutputOptions {
                            format: transcription::Format::Srt,
                            include_transcript: false,
                        },
                        local: &local,
                        ..options
                    },
                    cancel.clone(),
                    |progress| stages.lock().unwrap().push(progress.stage),
                )
                .await
                .unwrap();
                assert_eq!(
                    keep_original.files,
                    vec![work.path().canonicalize().unwrap().join("采访 - 转写.srt")]
                );
                assert_eq!(
                    fs::read_to_string(&keep_original.files[0]).unwrap(),
                    original_srt
                );
                assert!(!stages.into_inner().unwrap().contains(&Stage::Recognize));
                assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
                for (mode, format, suffix) in [
                    (None, transcription::Format::Srt, ".srt"),
                    (None, transcription::Format::Txt, ".txt"),
                    (
                        Some(VideoMode::Soft),
                        transcription::Format::Srt,
                        " - 软字幕.mkv",
                    ),
                    (
                        Some(VideoMode::SoftMp4),
                        transcription::Format::Srt,
                        " - 软字幕.mp4",
                    ),
                    (
                        Some(VideoMode::Hard),
                        transcription::Format::Srt,
                        " - 硬字幕.mp4",
                    ),
                ] {
                    let (plan, local) = discover_local(vec![video.clone()]).unwrap();
                    let stages = std::sync::Mutex::new(Vec::new());
                    let result = export(
                        &queue,
                        plan.files.into_iter().map(|file| file.source).collect(),
                        ExportOptions {
                            output: OutputOptions {
                                format,
                                include_transcript: true,
                            },
                            video: mode,
                            translator: Some(&translator),
                            local: &local,
                            ..options
                        },
                        cancel.clone(),
                        |progress| stages.lock().unwrap().push(progress.stage),
                    )
                    .await
                    .unwrap();
                    let output_name = format!("001 - 采访{suffix}");
                    assert_eq!(
                        result.results[0].output.as_deref(),
                        Some(output_name.as_str()),
                        "{:?}",
                        result.results[0].error
                    );
                    let directory = PathBuf::from(result.directory.unwrap());
                    let output = directory.join(output_name);
                    let text = fs::read_to_string(directory.join("001 - 采访.txt")).unwrap();
                    assert!(text.contains("中文字幕测试"));
                    assert!(!text.contains(" --> "));
                    if matches!(format, transcription::Format::Txt) {
                        assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
                    }
                    match mode {
                        None if matches!(format, transcription::Format::Srt) => {
                            let srt = fs::read_to_string(output).unwrap();
                            assert!(srt.contains(" --> ") && srt.contains("中文字幕测试"));
                            assert_eq!(timeline(&srt), timeline(&original_srt));
                            let stages = stages.into_inner().unwrap();
                            assert!(stages.contains(&Stage::Translate));
                            assert!(!stages.contains(&Stage::Recognize));
                            assert!(!stages.contains(&Stage::Extract));
                            assert_eq!(fs::read_dir(&cache).unwrap().count(), 0);
                        }
                        Some(VideoMode::Soft | VideoMode::SoftMp4) => {
                            let media = history_merge::inspect_output(&output, ffprobe)
                                .await
                                .unwrap();
                            let caption = media
                                .tracks
                                .iter()
                                .find(|track| track.kind == "subtitle")
                                .unwrap();
                            assert!(caption.default);
                            assert_eq!(caption.language.as_deref(), Some("zho"));
                            if matches!(mode, Some(VideoMode::SoftMp4)) {
                                assert_eq!(caption.codec.as_deref(), Some("mov_text"));
                            }
                            let extract = Command::new(ffmpeg)
                                .args(["-v", "error", "-i"])
                                .arg(&output)
                                .args(["-map", "0:s:0", "-f", "srt", "-"])
                                .output()
                                .unwrap();
                            assert!(extract.status.success());
                            assert!(
                                String::from_utf8_lossy(&extract.stdout).contains("中文字幕测试")
                            );
                        }
                        Some(VideoMode::Hard) => {
                            let media = history_merge::inspect_output(&output, ffprobe)
                                .await
                                .unwrap();
                            assert_eq!(
                                media
                                    .tracks
                                    .iter()
                                    .map(|track| track.kind)
                                    .collect::<Vec<_>>(),
                                ["video", "audio"]
                            );
                            let frames = Command::new(ffmpeg)
                                .args(["-v", "error", "-i"])
                                .arg(&output)
                                .args(["-an", "-pix_fmt", "gray", "-f", "rawvideo", "-"])
                                .output()
                                .unwrap();
                            assert!(frames.status.success());
                            assert!(
                                frames.stdout.iter().filter(|pixel| **pixel > 160).count() > 100
                            );
                        }
                        None => {}
                    }
                }
            }
            assert_eq!(fs::read(audio).unwrap(), original_audio);
            assert_eq!(fs::read(video).unwrap(), original_video);
            assert!(queue.snapshot().tasks.is_empty());
        });
    }
}
