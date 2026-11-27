use super::{SelectedMedia, SourceTrack};
use crate::model::{audio_formats::Format, DownloadOptions, Mode};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Step {
    Save,
    Stream,
    MergeTracks,
    Remux,
    VideoEncode,
    EditingCheck,
    ProResCheck,
    KeepEditingSource,
    ExtractAudio,
    AudioEncode,
    AudioCheck,
    FastClip,
    PreciseClip,
    SplitChapters,
    RemoveSegments,
    EmbedSubtitles,
    WriteMediaInfo,
    ExportPackAudio,
    NormalizeAudio,
    Transcribe,
    Sidecars,
    Unconfirmed,
}

pub(super) fn media_steps(
    media: &SelectedMedia,
    selected: &[SourceTrack],
    options: &DownloadOptions,
) -> Vec<Step> {
    let mut steps = Vec::new();
    if selected.len() > 1 {
        steps.push(Step::MergeTracks);
    }
    if options.wants_video() {
        match options.container.as_str() {
            "mov" => steps.push(Step::ProResCheck),
            "mp4" if options.edit_compatible_mp4 => steps.push(Step::EditingCheck),
            "original" => (),
            target => match media.ext.as_deref() {
                Some(source) if source.eq_ignore_ascii_case(target) => (),
                Some(_) if target == "webm" => steps.push(Step::VideoEncode),
                Some(_) => steps.push(Step::Remux),
                None => steps.push(Step::Unconfirmed),
            },
        }
        if options.keep_editing_source {
            steps.push(Step::KeepEditingSource);
        }
    } else if options.mode == Mode::Audio {
        if options.audio_loudness.is_some() {
            steps.extend([Step::NormalizeAudio, Step::AudioEncode]);
        } else if options.precise_audio_clip() {
            steps.push(Step::AudioEncode);
        } else {
            steps.extend(audio_step(media, options));
        }
    }
    if steps.is_empty() {
        steps.push(match media.source.protocol.as_deref() {
            Some("http" | "https") if media.ext.is_some() => Step::Save,
            Some(protocol) if protocol.starts_with("m3u8") || protocol.starts_with("http_dash") => {
                Step::Stream
            }
            _ => Step::Unconfirmed,
        });
    }
    steps
}

fn audio_step(media: &SelectedMedia, options: &DownloadOptions) -> Option<Step> {
    let format = options.audio_format.as_str();
    let audio_only = media.source.vcodec.as_deref() == Some("none");
    let codec = media
        .source
        .acodec
        .as_deref()
        .filter(|codec| *codec != "none")
        .map(|codec| {
            if codec.starts_with("mp4a.40.") {
                "aac"
            } else {
                codec
            }
        });
    if format == "original" {
        return match (media.source.vcodec.as_deref(), codec) {
            (Some("none"), Some(_)) => None,
            (Some(_), Some(_)) => Some(Step::ExtractAudio),
            _ => Some(Step::AudioCheck),
        };
    }
    if format == "best" {
        return Some(Step::AudioCheck);
    }
    let ext = media.ext.as_deref();
    // yt-dlp skips an already matching target extension before inspecting the codec.
    let upstream_target = if format == "aiff" { "wav" } else { format };
    if ext == Some(upstream_target) && format != "aiff" {
        return None;
    }
    if matches!(format, "alac" | "aiff") {
        return Some(Step::AudioEncode);
    }
    let Some(codec) = codec else {
        return Some(Step::AudioCheck);
    };
    let matched = match format {
        "m4a" => codec == "aac",
        _ => codec == format,
    };
    if matched {
        let extension = Format::find(format).and_then(|format| format.extension);
        if audio_only && ext == extension {
            None
        } else {
            Some(Step::ExtractAudio)
        }
    } else {
        Some(Step::AudioEncode)
    }
}

pub(super) fn extra_steps(
    options: &DownloadOptions,
    includes_media: bool,
    subtitles_selected: bool,
    transcribe: bool,
) -> Vec<Step> {
    let mut steps = Vec::new();
    let advanced = &options.advanced;
    if !includes_media && !transcribe {
        steps.push(Step::Sidecars);
    }
    if advanced.chapter_filter().is_some() || (options.has_clips() && !options.fast_clip) {
        steps.push(Step::PreciseClip);
    } else if options.has_clips() {
        steps.push(Step::FastClip);
    }
    if advanced.split_chapters {
        steps.push(Step::SplitChapters);
    }
    if !options.remove_ranges.is_empty()
        || !advanced.sponsor_remove.is_empty()
        || advanced
            .remove_chapters
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
    {
        steps.push(Step::RemoveSegments);
    }
    if advanced.embed_subtitles && subtitles_selected {
        steps.push(Step::EmbedSubtitles);
    }
    if advanced.embed_cover
        || advanced.embed_metadata
        || advanced.embed_info_json
        || advanced.embed_chapters
        || !advanced.sponsor_mark.is_empty()
    {
        steps.push(Step::WriteMediaInfo);
    }
    if options.wants_pack_audio() {
        steps.push(Step::ExportPackAudio);
        if options.audio_loudness.is_some() {
            steps.push(Step::NormalizeAudio);
        }
    }
    if transcribe {
        steps.push(Step::Transcribe);
    }
    steps
}
