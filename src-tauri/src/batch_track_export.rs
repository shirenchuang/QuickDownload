use crate::{
    audio_export,
    batch_media::{self, Progress, Source},
    engine::safe_component,
    history_merge::{self, OutputTrack},
    model::{audio_preference::canonical_code, validate_selected_directory},
    queue::Queue,
    subtitle_export,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum TrackChoice {
    Default,
    All,
}

#[derive(Deserialize)]
pub(crate) struct AudioOptions {
    format: String,
    bitrate: u32,
    #[serde(rename = "audioQuality")]
    audio_quality: Option<u8>,
    tracks: TrackChoice,
    loudness: Option<crate::audio_loudness::Target>,
}

impl AudioOptions {
    pub(crate) fn validate(&self) -> Result<(), String> {
        audio_export::validate_format(
            &self.format,
            self.bitrate,
            self.audio_quality,
            self.loudness,
        )
        .map(|_| ())
    }
}

#[derive(Deserialize)]
pub(crate) struct SubtitleOptions {
    format: subtitle_export::Format,
    tracks: TrackChoice,
    #[serde(default)]
    languages: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum TrackOptions {
    Audio(AudioOptions),
    Subtitle(SubtitleOptions),
}

impl TrackOptions {
    pub(crate) fn validate(&self) -> Result<(), String> {
        match self {
            Self::Audio(audio) => audio.validate(),
            Self::Subtitle(subtitle) => {
                let mut seen = HashSet::new();
                if subtitle.languages.len() > 6
                    || subtitle.languages.iter().any(|language| {
                        canonical_code(language).is_none_or(|code| !seen.insert(code))
                    })
                {
                    return Err("请填写最多 6 种不同的字幕语言代码。".into());
                }
                Ok(())
            }
        }
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Audio(_) => "音轨",
            Self::Subtitle(_) => "字幕",
        }
    }
}

#[derive(Serialize)]
struct Outcome {
    #[serde(flatten)]
    source: Source,
    files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skipped: Option<usize>,
    error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) directory: Option<String>,
    results: Vec<Outcome>,
    cancelled: bool,
}

pub(crate) struct ExportOptions<'a> {
    pub(crate) destination: &'a Path,
    pub(crate) tracks: TrackOptions,
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
    pub(crate) local: &'a HashMap<Uuid, PathBuf>,
}

pub(crate) async fn export(
    queue: &Queue,
    sources: Vec<Source>,
    options: ExportOptions<'_>,
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    validate_selected_directory(options.destination)?;
    let label = options.tracks.label();
    let mut scratch = Some(
        tempfile::Builder::new()
            .prefix(&format!("批量{label}-"))
            .tempdir_in(options.destination)
            .map_err(|error| format!("无法创建批量{label}文件夹。{error}"))?,
    );
    let directory = scratch
        .as_ref()
        .expect("batch track directory")
        .path()
        .to_path_buf();
    let total = sources.len();
    let mut results = Vec::with_capacity(total);
    let mut saved = HashSet::new();
    for (index, source) in sources.into_iter().enumerate() {
        if *cancel.borrow() {
            break;
        }
        progress(Progress {
            finished: results.len(),
            total,
            current: source.name().into(),
        });
        if *cancel.borrow() {
            break;
        }
        let input = batch_media::resolve(queue, &source, options.local).and_then(|path| {
            path.canonicalize()
                .map_err(|_| "所选媒体已移动或无法读取。".into())
        });
        let (files, skipped, error) = match input {
            Ok(path) if !saved.contains(&path) => {
                match export_one(&path, index + 1, &directory, &options, &mut cancel).await {
                    Ok((files, skipped)) => {
                        saved.insert(path);
                        if let Some(work) = scratch.take() {
                            let _ = work.keep();
                        }
                        (files, (skipped > 0).then_some(skipped), None)
                    }
                    Err(_) if *cancel.borrow() => break,
                    Err(error) => (Vec::new(), None, Some(error)),
                }
            }
            Ok(_) => (
                Vec::new(),
                None,
                Some("同一个媒体文件已在本批导出。".into()),
            ),
            Err(error) => (Vec::new(), None, Some(error)),
        };
        results.push(Outcome {
            source,
            files,
            skipped,
            error,
        });
    }
    Ok(Receipt {
        directory: scratch
            .is_none()
            .then(|| directory.to_string_lossy().into_owned()),
        results,
        cancelled: *cancel.borrow(),
    })
}

async fn export_one(
    path: &Path,
    position: usize,
    directory: &Path,
    options: &ExportOptions<'_>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(Vec<String>, usize), String> {
    let media = history_merge::inspect_output_cancellable(path, options.ffprobe, cancel).await?;
    let stem = path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("成品");
    let name = format!("{position:03} - {}", safe_component(stem));
    let work = tempfile::Builder::new()
        .prefix(&name)
        .rand_bytes(0)
        .tempdir_in(directory)
        .map_err(|error| format!("无法创建输出文件夹。{error}"))?;
    let (files, skipped): (Vec<String>, usize) = match &options.tracks {
        TrackOptions::Audio(audio) => {
            let candidates: Vec<_> = media
                .tracks
                .iter()
                .filter(|track| track.kind == "audio")
                .collect();
            if candidates.is_empty() {
                return Err("文件没有可导出的音轨。".into());
            }
            let indices = select_indices(&candidates, audio.tracks);
            let tracks = audio_export::plan(
                &media.tracks,
                &indices,
                &audio.format,
                audio.bitrate,
                audio.audio_quality,
                audio.loudness,
            )?;
            audio_export::export_in(path, work, &tracks, options.ffmpeg, cancel).await?;
            (tracks.into_iter().map(|track| track.name).collect(), 0)
        }
        TrackOptions::Subtitle(subtitle) => {
            let (indices, skipped) = select_subtitles(&media.tracks, subtitle)?;
            let tracks = subtitle_export::plan(&media.tracks, &indices, subtitle.format)?;
            subtitle_export::export_in(path, work, &tracks, options.ffmpeg, cancel).await?;
            (
                tracks.into_iter().map(|track| track.name).collect(),
                skipped,
            )
        }
    };
    Ok((
        files
            .into_iter()
            .map(|file| format!("{name}/{file}"))
            .collect(),
        skipped,
    ))
}

fn select_indices(tracks: &[&OutputTrack], choice: TrackChoice) -> Vec<usize> {
    match choice {
        TrackChoice::Default => tracks
            .iter()
            .find(|track| track.default)
            .or_else(|| tracks.first())
            .into_iter()
            .map(|track| track.index)
            .collect(),
        TrackChoice::All => tracks.iter().map(|track| track.index).collect(),
    }
}

fn select_subtitles(
    tracks: &[OutputTrack],
    options: &SubtitleOptions,
) -> Result<(Vec<usize>, usize), String> {
    let subtitles: Vec<_> = tracks
        .iter()
        .filter(|track| track.kind == "subtitle")
        .collect();
    if subtitles.is_empty() {
        return Err("文件没有内嵌字幕。".into());
    }
    let languages: Vec<_> = options
        .languages
        .iter()
        .filter_map(|code| canonical_code(code))
        .collect();
    let matches: Vec<_> = subtitles
        .into_iter()
        .filter(|track| {
            languages.is_empty()
                || canonical_code(track.language.as_deref().unwrap_or("und")).is_some_and(|code| {
                    languages.iter().any(|language| {
                        code == *language
                            || code
                                .strip_prefix(language)
                                .is_some_and(|suffix| suffix.starts_with('-'))
                    })
                })
        })
        .collect();
    if matches.is_empty() {
        return Err("未找到指定语种的内嵌字幕。".into());
    }
    let compatible: Vec<_> = matches
        .iter()
        .copied()
        .filter(|track| {
            track.subtitle_export.is_some_and(|support| {
                matches!(options.format, subtitle_export::Format::Original) || support.text
            })
        })
        .collect();
    if compatible.is_empty() {
        return Err("所选格式没有可导出的字幕轨，可尝试按原轨格式保存。".into());
    }
    let skipped = match options.tracks {
        TrackChoice::All => matches.len() - compatible.len(),
        TrackChoice::Default => 0,
    };
    Ok((select_indices(&compatible, options.tracks), skipped))
}
