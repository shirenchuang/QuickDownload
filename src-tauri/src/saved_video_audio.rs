use crate::{automatic_transcription::SourceStamp, history_merge::inspect_output_cancellable};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Check {
    pub(crate) tracks: usize,
    pub(crate) stamp: SourceStamp,
}

#[derive(Default)]
pub(crate) struct Inspection {
    pub(crate) audio: BTreeMap<String, Check>,
    pub(crate) min_subtitle_tracks: Option<usize>,
}

fn stamp(path: &Path) -> Option<SourceStamp> {
    let metadata = fs::symlink_metadata(path).ok()?;
    metadata
        .is_file()
        .then(|| SourceStamp::from_metadata(&metadata))
        .flatten()
}

pub(crate) async fn inspect(
    root: &Path,
    videos: Vec<PathBuf>,
    ffprobe: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Inspection {
    let mut checked = Inspection::default();
    // A slow or unreadable output must not hold up saving the finished download.
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        for path in videos {
            if *cancel.borrow() {
                break;
            }
            let Some(relative) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
                continue;
            };
            let Some(before) = stamp(&path) else { continue };
            let Ok(media) = inspect_output_cancellable(&path, ffprobe, cancel).await else {
                continue;
            };
            if media.tracks.iter().any(|track| track.kind == "video")
                && stamp(&path) == Some(before)
            {
                let tracks = media
                    .tracks
                    .iter()
                    .filter(|track| track.kind == "audio")
                    .count();
                let subtitles = media
                    .tracks
                    .iter()
                    .filter(|track| track.kind == "subtitle")
                    .count();
                checked.min_subtitle_tracks = Some(
                    checked
                        .min_subtitle_tracks
                        .map_or(subtitles, |lowest| lowest.min(subtitles)),
                );
                checked.audio.insert(
                    relative.replace('\\', "/"),
                    Check {
                        tracks,
                        stamp: before,
                    },
                );
            }
        }
    })
    .await;
    checked
}
