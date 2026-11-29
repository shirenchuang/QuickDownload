mod source;
mod subtitle;
pub(crate) use source::source_page;
pub(crate) use subtitle::retime_lyrics_as_srt;
pub(crate) use subtitle::timed_text_as_srt;

use crate::{
    automatic_transcription::SourceStamp, engine::published_dir, history_merge,
    model::{MissingAttachment, MissingSubtitleTrack, Subtitle, Task},
};
use serde::Serialize;
use std::{
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

const CHAPTERS: &str = "章节";
pub(crate) const EDITING_SOURCES: &str = "转换前";
pub(crate) const SUBTITLE_PREVIEW_BYTES: usize = 256 * 1024;

pub(crate) fn chapter_output_directory(directory: &Path) -> Result<Option<PathBuf>, String> {
    output_subdirectory(directory, CHAPTERS)
}

pub(crate) fn editing_source_directory(directory: &Path) -> Result<Option<PathBuf>, String> {
    output_subdirectory(directory, EDITING_SOURCES)
}

pub(crate) fn output_subdirectory(directory: &Path, name: &str) -> Result<Option<PathBuf>, String> {
    let path = directory.join(name);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        _ => {
            check_directory(&path, true)?;
            Ok(Some(path))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
enum FileKind {
    Video,
    Audio,
    Subtitle,
    Cover,
    Details,
    #[serde(rename = "replayChat")]
    ReplayChat,
    #[serde(rename = "sourceFragments")]
    SourceFragments,
    Other,
}

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ReviewKind {
    Media,
    Subtitle,
    Source,
    Description,
    #[serde(rename = "replayChat")]
    ReplayChat,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputFile {
    pub(crate) name: String,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    modified_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    video_audio_tracks: Option<usize>,
    kind: FileKind,
    primary: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    editing_source: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    source_track: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    transcription: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    transcription_origin: Option<TranscriptionOrigin>,
    #[serde(skip_serializing_if = "Option::is_none")]
    translation_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    translation_track: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    bilingual_translation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<ReviewKind>,
}

#[derive(Clone, Serialize)]
struct TranscriptionOrigin {
    name: String,
    verified: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    video: bool,
    #[serde(rename = "audioStream", skip_serializing_if = "Option::is_none")]
    audio_stream: Option<usize>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Review {
    Media {
        #[serde(flatten)]
        info: history_merge::OutputMedia,
    },
    Subtitle {
        text: String,
        truncated: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        cues: Vec<subtitle::Cue>,
    },
    Source {
        #[serde(flatten)]
        info: source::SourceInformation,
    },
    Description {
        text: String,
        truncated: bool,
    },
    #[serde(rename = "replayChat")]
    ReplayChat {
        page: crate::replay_chat_archive::Page,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Inventory {
    directory: String,
    pub(crate) files: Vec<OutputFile>,
    pub(crate) missing_primary: bool,
}

impl Inventory {
    pub(crate) fn saved_attachment_files<'a>(
        &'a self,
        task: &'a Task,
        attachment: MissingAttachment,
    ) -> impl Iterator<Item = &'a OutputFile> {
        self.files.iter().filter(move |file| {
            !task.missing_attachments.contains(&attachment)
                && file.bytes > 0
                && match attachment {
                    MissingAttachment::Cover => {
                        task.options.wants_cover()
                            && file.kind == FileKind::Cover
                            && task
                                .options
                                .advanced
                                .matches_thumbnail(&file.name.to_ascii_lowercase())
                    }
                    MissingAttachment::Description => {
                        task.options.wants_description()
                            && matches!(file.review, Some(ReviewKind::Description))
                    }
                    _ => false,
                }
        })
    }

    pub(crate) fn saved_source_subtitles<'a>(
        &'a self,
        task: &'a Task,
    ) -> Vec<(&'a Subtitle, &'a OutputFile)> {
        let selected = task
            .options
            .subtitle_selection()
            .for_item(&task.item.subtitles);
        self.files
            .iter()
            .filter(|file| {
                file.bytes > 0
                    && file.kind == FileKind::Subtitle
                    && !file.transcription
                    && file.translation_source.is_none()
                    && !file.editing_source
                    && !file.source_track
                    && if task.options.saves_native_subtitles() {
                        task.subtitle_files.contains(&file.name)
                    } else {
                        file.name.rsplit_once('.').is_some_and(|(_, extension)| {
                            extension.eq_ignore_ascii_case(&task.options.subtitle_format)
                        })
                    }
            })
            .filter_map(|file| Some((subtitle_track_for_filename(&file.name, &selected)?, file)))
            .collect()
    }
}

struct Location {
    directory: PathBuf,
    primary: Option<String>,
    managed: bool,
    subdirectories: Vec<(String, PathBuf)>,
    associated_files: Vec<String>,
}

pub(crate) fn managed_directory(task: &Task) -> PathBuf {
    task.relocated_directory
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| published_dir(task))
}

pub(crate) fn check_directory(directory: &Path, managed: bool) -> Result<(), String> {
    let metadata = fs::symlink_metadata(directory).map_err(|error| match error.kind() {
        ErrorKind::NotFound => "成品文件夹已移动或删除".into(),
        _ => format!("无法访问成品文件夹。{error}"),
    })?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("成品目录位置已变更".into());
    }
    // A Windows junction can resolve to another directory without being a symlink.
    #[cfg(windows)]
    if managed && directory.parent().is_some() {
        let parent = directory.parent().ok_or("成品文件夹位置无效")?;
        let name = directory.file_name().ok_or("成品文件夹位置无效")?;
        let actual = directory
            .canonicalize()
            .map_err(|error| format!("无法访问成品文件夹。{error}"))?;
        let expected = parent
            .canonicalize()
            .map_err(|error| format!("无法访问成品文件夹。{error}"))?
            .join(name);
        if actual != expected {
            return Err("成品目录位置已变更".into());
        }
    }
    #[cfg(not(windows))]
    let _ = managed;
    Ok(())
}

impl Location {
    fn of(task: &Task) -> Result<Self, String> {
        let recorded = Path::new(task.output_path.as_deref().ok_or("没有记录成品位置")?);
        let published = managed_directory(task);
        let (directory, primary) = if recorded == published {
            (published.as_path(), None)
        } else {
            let directory = recorded.parent().ok_or("成品位置无效")?;
            let name = recorded
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("成品文件名无效")?;
            (directory, Some(name.to_owned()))
        };
        let managed = directory == published;
        check_directory(directory, managed)?;
        if managed && task.folder_name.is_some() && !crate::output_folders::owns(task, directory) {
            return Err("成品文件夹已移动或被替换".into());
        }
        let mut subdirectories = Vec::new();
        if managed {
            if let Ok(tracks) = crate::source_tracks::track_directories(directory, &task.options) {
                subdirectories.extend(
                    tracks
                        .into_iter()
                        .map(|(folder, kind, path)| (format!("{folder}/{kind}"), path)),
                );
            }
        }
        if managed && (task.options.keep_editing_source || task.options.keep_audio_source) {
            if let Ok(Some(sources)) = editing_source_directory(directory) {
                subdirectories.push((EDITING_SOURCES.into(), sources));
            }
        }
        if managed && task.options.advanced.split_chapters {
            if let Ok(Some(chapters)) = chapter_output_directory(directory) {
                if task.options.keep_editing_source {
                    if let Ok(Some(sources)) = editing_source_directory(&chapters) {
                        subdirectories.push((format!("{CHAPTERS}/{EDITING_SOURCES}"), sources));
                    }
                }
                subdirectories.push((CHAPTERS.into(), chapters));
            }
        }
        Ok(Self {
            directory: directory.to_path_buf(),
            primary,
            managed,
            subdirectories,
            associated_files: task
                .transcription_files
                .iter()
                .chain(task.subtitle_translations.keys())
                .cloned()
                .collect(),
        })
    }

    fn file(&self, name: &str) -> Option<(PathBuf, fs::Metadata)> {
        if !self.managed
            && self.primary.as_deref() != Some(name)
            && !self.associated_files.iter().any(|file| file == name)
        {
            return None;
        }
        let (directory, file_name) = match name.rsplit_once('/') {
            Some((prefix, leaf)) => (
                self.subdirectories
                    .iter()
                    .find(|(key, _)| key == prefix)?
                    .1
                    .as_path(),
                leaf,
            ),
            None => (self.directory.as_path(), name),
        };
        let path = Path::new(file_name);
        if path.file_name()?.to_str()? != file_name
            || file_name.contains(['/', '\\', ':'])
            || file_name.starts_with('.')
            || matches!(
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("part" | "tmp" | "ytdl")
            )
        {
            return None;
        }
        let path = directory.join(path);
        let metadata = fs::symlink_metadata(&path).ok()?;
        (metadata.is_file() && metadata.len() > 0).then_some((path, metadata))
    }
}

pub(crate) fn transcription_names(
    task: &Task,
    source: &str,
    original_path: &Path,
    files: &[&Path],
) -> Result<Vec<String>, String> {
    let location = Location::of(task)?;
    let (current, _) = location
        .file(source)
        .ok_or("原文件已移动，请重新提交转写。")?;
    if current != original_path {
        return Err("原文件已移动，请重新提交转写。".into());
    }
    files
        .iter()
        .map(|path| {
            let relative = path
                .strip_prefix(&location.directory)
                .map_err(|_| "转写成品目录不一致。")?;
            let name = relative
                .iter()
                .map(|component| component.to_str())
                .collect::<Option<Vec<_>>>()
                .ok_or("转写成品文件名无效。")?
                .join("/");
            if path.parent() != original_path.parent() {
                return Err("转写成品路径无效。".into());
            }
            Ok(name)
        })
        .collect()
}

pub(crate) fn available_transcription_checkpoints(task: &Task) -> std::collections::HashSet<&str> {
    if task.automatic_transcription_checkpoints.is_empty() {
        return Default::default();
    }
    let Ok(location) = Location::of(task) else {
        return Default::default();
    };
    task.automatic_transcription_checkpoints
        .iter()
        .filter_map(|(source, checkpoint)| {
            let (original, metadata) = location.file(source)?;
            if SourceStamp::from_metadata(&metadata) != Some(checkpoint.stamp)
                || checkpoint.files.is_empty()
                || !checkpoint.files.iter().all(|name| {
                    task.transcription_files.contains(name)
                        && location
                            .file(name)
                            .is_some_and(|(path, _)| path.parent() == original.parent())
                })
            {
                return None;
            }
            Some(source.as_str())
        })
        .collect()
}

fn transcription_origin<'a>(
    task: &'a Task,
    version: &str,
) -> Option<(&'a str, Option<SourceStamp>)> {
    if let Some(source) = task.transcription_sources.get(version) {
        return Some((&source.name, source.stamp));
    }
    let (source, checkpoint) = task
        .automatic_transcription_checkpoints
        .iter()
        .find(|(_, checkpoint)| checkpoint.files.iter().any(|file| file == version))?;
    Some((source, Some(checkpoint.stamp)))
}

fn verified_transcription_origin(
    location: &Location,
    name: &str,
    stamp: Option<SourceStamp>,
) -> Option<PathBuf> {
    let expected = stamp?;
    let (path, metadata) = location.file(name)?;
    (SourceStamp::from_metadata(&metadata) == Some(expected)).then_some(path)
}

pub(crate) fn transcription_clip_source(
    task: &Task,
    version: &str,
    source: &str,
) -> Result<PathBuf, String> {
    const UNAVAILABLE: &str = "字幕对应的原文件已变更或无法读取。请刷新转写版本。";
    let location = Location::of(task)?;
    let (name, stamp) = transcription_origin(task, version).ok_or(UNAVAILABLE)?;
    if name != source
        || !task.transcription_files.iter().any(|file| file == version)
        || location.file(version).is_none()
    {
        return Err(UNAVAILABLE.into());
    }
    verified_transcription_origin(&location, name, stamp).ok_or_else(|| UNAVAILABLE.into())
}

pub(crate) fn needs_relink(task: &Task) -> bool {
    let Ok(location) = Location::of(task) else {
        return true;
    };
    let mut expected = location
        .primary
        .iter()
        .chain(&task.media_files)
        .chain(&task.audio_files)
        .chain(
            task.subtitle_files
                .iter()
                .filter(|_| task.options.mode == crate::model::Mode::Subs),
        )
        .peekable();
    if expected.peek().is_none() {
        crate::engine::select_output(task, &location.directory).is_err()
    } else {
        expected.any(|name| location.file(name).is_none())
    }
}

pub(crate) fn relinked_path(task: &Task) -> Result<PathBuf, String> {
    let location = Location::of(task)?;
    if let Some(name) = &location.primary {
        return location
            .file(name)
            .map(|(path, _)| path)
            .ok_or_else(|| "成品文件已移动、删除或无法访问".into());
    }
    Ok(location.directory)
}

fn classify(task: &Task, name: &str, primary: bool) -> FileKind {
    if task.transcription_files.iter().any(|file| file == name) {
        return if name.ends_with(".mp4") || name.ends_with(".mkv") {
            FileKind::Video
        } else {
            FileKind::Subtitle
        };
    }
    if let Some(kind) = source_track_kind(task, name) {
        return kind;
    }
    if task.options.transfer.keep_fragments
        && name == crate::source_fragments::archive_name(task.options.advanced.ascii_filenames)
        && !primary
    {
        return FileKind::SourceFragments;
    }
    if crate::replay_chat::is_chat_file(Path::new(name)) {
        return FileKind::ReplayChat;
    }
    if task.options.keep_editing_source && is_editing_source(task, name) {
        return FileKind::Video;
    }
    if task.audio_files.iter().any(|audio| audio == name) {
        return FileKind::Audio;
    }
    if task.subtitle_files.iter().any(|subtitle| subtitle == name) {
        return FileKind::Subtitle;
    }
    if task.options.advanced.is_chapter_sidecar(name) {
        return FileKind::Details;
    }
    let name = name.to_ascii_lowercase();
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    match extension {
        "srt" | "vtt" | "ass" | "ssa" | "ttml" | "lrc" => FileKind::Subtitle,
        "txt"
            if task.options.saves_subtitle_sidecars() && task.options.subtitle_format == "txt" =>
        {
            FileKind::Subtitle
        }
        "avif" | "bmp" | "gif" | "heic" | "jpeg" | "jpg" | "jxl" | "png" | "tif" | "tiff"
        | "webp" => FileKind::Cover,
        "description" | "desktop" | "json" | "url" | "webloc" => FileKind::Details,
        _ if primary && task.options.mode == crate::model::Mode::Audio => FileKind::Audio,
        _ if primary && task.options.wants_video() => FileKind::Video,
        "3gp" | "avi" | "flv" | "m4v" | "mkv" | "mov" | "mp4" | "mpeg" | "mpg" | "ts" | "webm" => {
            FileKind::Video
        }
        "aac" | "aiff" | "flac" | "m4a" | "mka" | "mp3" | "oga" | "ogg" | "opus" | "wav"
        | "wma" => FileKind::Audio,
        _ => FileKind::Other,
    }
}

pub(crate) fn missing_file_attachments(
    task: &Task,
    files: &[PathBuf],
    reported_subtitles: &[String],
) -> Vec<MissingAttachment> {
    let options = &task.options;
    let mut subtitle = !reported_subtitles.is_empty();
    let mut cover = false;
    let mut description = false;
    for file in files {
        let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let extension = file
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        match classify(task, name, false) {
            FileKind::Subtitle => {
                subtitle |= options.saves_native_subtitles()
                    || extension.eq_ignore_ascii_case(&options.subtitle_format);
            }
            FileKind::Cover => cover = true,
            FileKind::Details if extension.eq_ignore_ascii_case("description") => {
                description = true;
            }
            _ => {}
        }
    }
    [
        (
            options.saves_subtitle_sidecars() && !subtitle,
            MissingAttachment::Subtitle,
        ),
        (options.wants_cover() && !cover, MissingAttachment::Cover),
        (
            options.wants_description() && !description,
            MissingAttachment::Description,
        ),
    ]
    .into_iter()
    .filter_map(|(missing, kind)| missing.then_some(kind))
    .collect()
}

pub(crate) fn missing_saved_subtitle_tracks(
    task: &Task,
    files: &[PathBuf],
    reported_subtitles: &[String],
    selected: &[&Subtitle],
) -> Vec<MissingSubtitleTrack> {
    let mut found = std::collections::BTreeSet::new();
    for path in files {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let native = reported_subtitles.iter().any(|file| file == name);
        let converted = classify(task, name, false) == FileKind::Subtitle
            && path.extension().is_some_and(|extension| {
                extension.eq_ignore_ascii_case(&task.options.subtitle_format)
            });
        if !native && !converted {
            continue;
        }
        let Some(track) = subtitle_track_for_filename(name, selected) else {
            // Without an identifiable filename, a language-specific warning would be a guess.
            return Vec::new();
        };
        found.insert(track.id.as_str());
    }
    selected.iter().filter(|track| !found.contains(track.id.as_str())).map(|track| {
        MissingSubtitleTrack { id: track.id.clone(), automatic: Some(track.automatic), file_only: true }
    }).collect()
}

fn subtitle_track_for_filename<'a>(name: &str, selected: &[&'a Subtitle]) -> Option<&'a Subtitle> {
    let (stem, _) = name.rsplit_once('.')?;
    selected.iter().copied().filter(|track| {
        stem.strip_suffix(&track.id).is_some_and(|prefix| prefix.ends_with('.'))
    }).max_by_key(|track| track.id.len())
}

fn source_track_kind(task: &Task, name: &str) -> Option<FileKind> {
    if !crate::source_tracks::enabled(&task.options) {
        return None;
    }
    let (folder, path) = name.split_once('/')?;
    let (kind, _) = path.split_once('/')?;
    if folder != crate::source_tracks::directory_name(task.options.advanced.ascii_filenames) {
        return None;
    }
    match kind {
        "audio" => Some(FileKind::Audio),
        "video" => Some(FileKind::Video),
        _ => None,
    }
}

fn is_editing_source(task: &Task, name: &str) -> bool {
    (task.options.keep_editing_source || task.options.keep_audio_source)
        && Path::new(name)
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|leaf| leaf == EDITING_SOURCES)
}

fn review_kind(kind: &FileKind, name: &str) -> Option<ReviewKind> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match (kind, extension.as_str()) {
        (
            FileKind::Video | FileKind::Audio,
            "3gp" | "aac" | "ac3" | "aif" | "aiff" | "avi" | "flac" | "flv" | "m4a" | "m4v" | "mka"
            | "mkv" | "mov" | "mp3" | "mp4" | "mpeg" | "mpg" | "oga" | "ogg" | "opus" | "ts"
            | "wav" | "webm" | "wma",
        ) => Some(ReviewKind::Media),
        (
            FileKind::Subtitle,
            "ass" | "dfxp" | "json3" | "lrc" | "sami" | "sbv" | "smi" | "srt" | "srv1" | "srv2"
            | "srv3" | "ssa" | "ttml" | "txt" | "vtt" | "xml",
        ) => Some(ReviewKind::Subtitle),
        (FileKind::Details, "json") if name.to_ascii_lowercase().ends_with(".info.json") => {
            Some(ReviewKind::Source)
        }
        (FileKind::Details, "description") => Some(ReviewKind::Description),
        (FileKind::ReplayChat, "json") => Some(ReviewKind::ReplayChat),
        _ => None,
    }
}

fn file_names(directory: &Path) -> std::io::Result<impl Iterator<Item = String>> {
    Ok(fs::read_dir(directory)?.filter_map(|entry| entry.ok()?.file_name().into_string().ok()))
}

pub fn inventory(task: &Task) -> Result<Inventory, String> {
    let location = Location::of(task)?;
    let mut names = if location.managed {
        file_names(&location.directory)
            .map_err(|error| format!("无法读取成品清单。{error}"))?
            .collect::<Vec<_>>()
    } else {
        location
            .primary
            .iter()
            .chain(&location.associated_files)
            .cloned()
            .collect()
    };
    for (prefix, directory) in &location.subdirectories {
        if let Ok(entries) = file_names(directory) {
            names.extend(entries.map(|name| format!("{prefix}/{name}")));
        }
    }
    let video_extension = (location.primary.is_none()
        && task.media_files.is_empty()
        && task.options.wants_video()
        && !task.options.uses_original_media())
    .then_some(task.options.container.as_str());
    let subtitle_primary = task.options.mode == crate::model::Mode::Subs;
    let mut files: Vec<_> = names
        .into_iter()
        .filter_map(|name| {
            let (_, metadata) = location.file(&name)?;
            let transcription = task.transcription_files.contains(&name);
            let translation_source = task.subtitle_translations.get(&name).cloned();
            let transcription_origin = transcription
                .then(|| transcription_origin(task, &name))
                .flatten()
                .map(|(source_name, stamp)| {
                    let verified =
                        verified_transcription_origin(&location, source_name, stamp).is_some();
                    let primary = location.primary.as_deref() == Some(source_name)
                        || task.media_files.iter().any(|file| file == source_name);
                    TranscriptionOrigin {
                        name: source_name.to_owned(),
                        verified,
                        video: verified && classify(task, source_name, primary) == FileKind::Video,
                        audio_stream: task
                            .transcription_sources
                            .get(&name)
                            .filter(|_| verified)
                            .and_then(|source| source.audio_stream),
                    }
                });
            let primary = !transcription
                && translation_source.is_none()
                && (location.primary.as_deref() == Some(&name)
                    || task.media_files.contains(&name)
                    || task.audio_files.contains(&name)
                    || (subtitle_primary && task.subtitle_files.contains(&name))
                    || video_extension.is_some_and(|extension| {
                        !name.contains('/')
                            && !task.subtitle_files.contains(&name)
                            && name
                                .rsplit_once('.')
                                .is_some_and(|(_, found)| extension.eq_ignore_ascii_case(found))
                    }));
            let kind = classify(task, &name, primary);
            let primary = primary
                || (task.options.mode == crate::model::Mode::Cover && kind == FileKind::Cover);
            let video_audio_tracks = task.video_audio.get(&name).and_then(|check| {
                (kind == FileKind::Video && SourceStamp::from_metadata(&metadata) == Some(check.stamp))
                    .then_some(check.tracks)
            });
            Some(OutputFile {
                review: review_kind(&kind, &name),
                kind,
                editing_source: !transcription && is_editing_source(task, &name),
                source_track: !transcription && source_track_kind(task, &name).is_some(),
                transcription,
                transcription_origin,
                bilingual_translation: translation_source.is_some()
                    && task.bilingual_subtitle_translations.contains(&name),
                translation_track: task.subtitle_translation_tracks.get(&name).copied(),
                translation_source,
                name,
                bytes: metadata.len(),
                modified_at: metadata
                    .modified()
                    .ok()
                    .and_then(crate::file_times::seconds_since_epoch),
                video_audio_tracks,
                primary,
            })
        })
        .collect();
    files.sort_by(|left, right| {
        right
            .primary
            .cmp(&left.primary)
            .then_with(|| left.kind.cmp(&right.kind))
            .then_with(|| left.name.cmp(&right.name))
    });
    let missing_primary = location
        .primary
        .iter()
        .chain(&task.media_files)
        .chain(&task.audio_files)
        .chain(task.subtitle_files.iter().filter(|_| subtitle_primary))
        .any(|name| !files.iter().any(|file| file.name == *name))
        || ((video_extension.is_some() || task.options.mode == crate::model::Mode::Cover)
            && !files.iter().any(|file| file.primary));
    Ok(Inventory {
        directory: location.directory.to_string_lossy().into_owned(),
        files,
        missing_primary,
    })
}

pub fn file(task: &Task, name: &str) -> Result<PathBuf, String> {
    let location = Location::of(task)?;
    location
        .file(name)
        .map(|(path, _)| path)
        .ok_or_else(|| "成品文件已移动、删除或无法访问，请刷新清单".into())
}

pub(crate) fn cover_file(task: &Task, name: &str) -> Result<PathBuf, String> {
    if classify(task, name, false) != FileKind::Cover {
        return Err("请选择封面图片。".into());
    }
    file(task, name)
}

pub(crate) fn playback_selection(task: &Task) -> Result<Option<(String, PathBuf)>, String> {
    let inventory = inventory(task)?;
    let preferred = if task.options.wants_video() {
        FileKind::Video
    } else {
        FileKind::Audio
    };
    if task.media_files.len() > 1 {
        return Ok(None);
    }
    let mut candidates = inventory.files.iter().filter(|file| {
        file.primary
            && file.kind == preferred
            && file.review == Some(ReviewKind::Media)
            && (task.media_files.is_empty() || task.media_files.contains(&file.name))
    });
    let Some(candidate) = candidates.next() else {
        return Ok(None);
    };
    if candidates.next().is_some() {
        return Ok(None);
    }
    file(task, &candidate.name).map(|path| Some((candidate.name.clone(), path)))
}

#[cfg(test)]
pub(crate) fn playback_file(task: &Task) -> Result<Option<PathBuf>, String> {
    playback_selection(task).map(|selection| selection.map(|(_, path)| path))
}

pub(crate) fn is_transcribed_mkv(task: &Task, name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mkv"))
        && task.transcription_files.iter().any(|file| file == name)
}

pub(crate) fn untranslated_subtitles(task: &Task, bilingual: bool) -> Result<Vec<String>, String> {
    let files = inventory(task)?.files;
    let existing: std::collections::HashSet<&str> = files
        .iter()
        .filter(|file| file.bilingual_translation == bilingual)
        .filter_map(|file| file.translation_source.as_deref())
        .collect();
    Ok(files
        .iter()
        .filter(|file| {
            file.review == Some(ReviewKind::Subtitle)
                && file.translation_source.is_none()
                && !existing.contains(file.name.as_str())
                && crate::subtitle_translation::supports_history_file(Path::new(&file.name))
        })
        .map(|file| file.name.clone())
        .collect())
}

pub(crate) fn available_subtitle_translation(
    task: &Task,
    source: &str,
    bilingual: bool,
    embedded_track: Option<usize>,
) -> Option<PathBuf> {
    let location = Location::of(task).ok()?;
    task.subtitle_translations
        .iter()
        .find_map(|(name, original)| {
            (source == original && task.bilingual_subtitle_translations.contains(name) == bilingual
                && task.subtitle_translation_tracks.get(name).copied() == embedded_track)
                .then(|| location.file(name))
                .flatten()
                .map(|(path, _)| path)
        })
}

pub(crate) fn primary_av_files(task: &Task) -> Result<(Vec<String>, bool), String> {
    let preferred = if task.options.wants_video() {
        FileKind::Video
    } else {
        FileKind::Audio
    };
    primary_media_names(task, preferred)
}

pub(crate) struct PlaylistMedia {
    pub name: String,
    pub video: bool,
}

pub(crate) fn playlist_media(task: &Task) -> Result<(Vec<PlaylistMedia>, bool), String> {
    let inventory = inventory(task)?;
    let order: std::collections::HashMap<_, _> = task
        .media_files
        .iter()
        .chain(&task.audio_files)
        .enumerate()
        .map(|(index, name)| (name.as_str(), index))
        .collect();
    let mut files: Vec<_> = inventory
        .files
        .into_iter()
        .filter(|file| {
            file.primary && !file.editing_source && file.review == Some(ReviewKind::Media)
        })
        .collect();
    files.sort_by_key(|file| order.get(file.name.as_str()).copied().unwrap_or(usize::MAX));
    Ok((
        files
            .into_iter()
            .map(|file| PlaylistMedia {
                name: file.name,
                video: file.kind == FileKind::Video,
            })
            .collect(),
        inventory.missing_primary,
    ))
}

pub(crate) fn history_video_files(task: &Task) -> Result<(Vec<String>, bool), String> {
    primary_media_names(task, FileKind::Video)
}

fn primary_media_names(task: &Task, preferred: FileKind) -> Result<(Vec<String>, bool), String> {
    let inventory = inventory(task)?;
    let names = inventory
        .files
        .into_iter()
        .filter(|file| {
            file.primary && file.kind == preferred && file.review == Some(ReviewKind::Media)
        })
        .map(|file| file.name)
        .collect();
    Ok((names, inventory.missing_primary))
}

pub(crate) fn review_file(task: &Task, name: &str) -> Result<(PathBuf, ReviewKind), String> {
    let location = Location::of(task)?;
    let primary = location.primary.as_deref() == Some(name)
        || task.media_files.iter().any(|file| file == name);
    let kind = review_kind(&classify(task, name, primary), name)
        .ok_or("这个成品格式可在文件管理器中定位。")?;
    let (path, _) = location
        .file(name)
        .ok_or("成品文件已移动、删除或无法访问，请刷新清单")?;
    Ok((path, kind))
}

pub(crate) fn subtitle_preview(path: &Path) -> Result<Review, String> {
    let (text, truncated) =
        text_preview(path, SUBTITLE_PREVIEW_BYTES).map_err(|error| match error {
            TextPreviewError::Read => "无法读取字幕文件，请刷新清单",
            TextPreviewError::Encoding => {
                "无法识别字幕编码。可预览 UTF-8 或带 BOM 的 UTF-16 字幕。"
            }
        })?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let cues = subtitle::cues(&text, &extension.to_ascii_lowercase(), truncated);
    Ok(Review::Subtitle {
        text,
        truncated,
        cues,
    })
}

pub(crate) fn source_preview(path: &Path) -> Result<Review, String> {
    Ok(Review::Source {
        info: source::preview(path)?,
    })
}

pub(crate) const SOURCE_INFORMATION_LIMIT: u64 = source::SOURCE_BYTES as u64;

pub(crate) fn embedded_source_preview(bytes: &[u8]) -> Result<Review, String> {
    Ok(Review::Source {
        info: source::preview_bytes(bytes)?,
    })
}

pub(crate) fn description_preview(path: &Path) -> Result<Review, String> {
    let (text, truncated) =
        text_preview(path, source::DESCRIPTION_BYTES).map_err(|error| match error {
            TextPreviewError::Read => "无法读取简介文件，请刷新清单。",
            TextPreviewError::Encoding => {
                "无法识别简介编码。可预览 UTF-8 或带 BOM 的 UTF-16 文本。"
            }
        })?;
    Ok(Review::Description { text, truncated })
}

enum TextPreviewError {
    Read,
    Encoding,
}

fn text_preview(path: &Path, limit: usize) -> Result<(String, bool), TextPreviewError> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take((limit + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| TextPreviewError::Read)?;
    let truncated = bytes.len() > limit;
    bytes.truncate(limit);
    let text = decode_subtitle_text(&bytes, truncated).ok_or(TextPreviewError::Encoding)?;
    Ok((text, truncated))
}

pub(crate) fn decode_subtitle_text(bytes: &[u8], truncated: bool) -> Option<String> {
    match bytes {
        [0xff, 0xfe, data @ ..] | [0xfe, 0xff, data @ ..] => {
            let little_endian = bytes[0] == 0xff;
            if !truncated && data.len() % 2 != 0 {
                return None;
            }
            let mut chars: Vec<_> = data
                .chunks_exact(2)
                .map(|pair| {
                    let pair = [pair[0], pair[1]];
                    if little_endian {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    }
                })
                .collect();
            if truncated
                && chars
                    .last()
                    .is_some_and(|unit| (0xd800..=0xdbff).contains(unit))
            {
                chars.pop();
            }
            String::from_utf16(&chars).ok()
        }
        data => {
            let data = data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data);
            match std::str::from_utf8(data) {
                Ok(text) => Some(text.to_owned()),
                Err(error) if truncated && error.error_len().is_none() => {
                    std::str::from_utf8(&data[..error.valid_up_to()])
                        .ok()
                        .map(str::to_owned)
                }
                Err(_) => None,
            }
        }
    }
}

pub(crate) fn video_file(task: &Task, name: &str) -> Result<PathBuf, String> {
    let location = Location::of(task)?;
    let primary = location.primary.as_deref() == Some(name)
        || task.media_files.iter().any(|file| file == name);
    if classify(task, name, primary) != FileKind::Video {
        return Err("请选择成品清单中的视频文件。".into());
    }
    location
        .file(name)
        .map(|(path, _)| path)
        .ok_or_else(|| "选中的视频已移动、删除或无法访问。".into())
}

pub(crate) fn primary_videos(task: &Task) -> Result<Vec<PathBuf>, String> {
    let mut videos: Vec<_> = inventory(task)?
        .files
        .into_iter()
        .filter(|file| file.primary && file.kind == FileKind::Video)
        .collect();
    if videos.is_empty()
        || task.options.clip_ranges().len() > videos.len()
        || task
            .media_files
            .iter()
            .any(|name| !videos.iter().any(|video| &video.name == name))
    {
        return Err("合并来源缺少视频成品".into());
    }
    if !task.media_files.is_empty() {
        videos.sort_by_key(|video| {
            task.media_files
                .iter()
                .position(|name| name == &video.name)
                .unwrap_or(usize::MAX)
        });
    }
    videos
        .into_iter()
        .map(|file| video_file(task, &file.name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_preview_is_bounded_and_decodes_complete_characters() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("字幕.srt");
        let text = "字幕 <i>hello</i> 😀";
        let preview = |bytes: &[u8]| {
            fs::write(&path, bytes).unwrap();
            subtitle_preview(&path)
        };
        for bytes in [
            [b"\xef\xbb\xbf", text.as_bytes()].concat(),
            [
                vec![0xff, 0xfe],
                text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            ]
            .concat(),
            [
                vec![0xfe, 0xff],
                text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            ]
            .concat(),
        ] {
            assert!(
                matches!(preview(&bytes).unwrap(), Review::Subtitle { text: actual, truncated: false, .. } if actual == text)
            );
        }
        let mut large = vec![b'a'; SUBTITLE_PREVIEW_BYTES - 1];
        large.extend_from_slice("字".as_bytes());
        assert!(
            matches!(preview(&large).unwrap(), Review::Subtitle { text: actual, truncated: true, .. }
            if actual.len() == SUBTITLE_PREVIEW_BYTES - 1 && !actual.contains('\u{fffd}'))
        );
        assert!(preview(&[0xff]).is_err());
    }
}
