use crate::model::{DownloadOptions, MediaItem, Mode};
use serde::{Deserialize, Serialize};

pub(crate) const MAX_WAITING: usize = 1000;
pub(crate) const RECHECK_LIMIT: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Policy {
    #[default]
    OnAir,
    Replay,
    Exclude,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Disposition {
    Ready,
    Wait,
    Exclude,
}

impl Policy {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::OnAir
    }

    pub(crate) fn disposition(self, item: &MediaItem, options: &DownloadOptions) -> Disposition {
        let status = item.live_status.as_deref();
        let supports_recording = options.wants_video() || options.mode == Mode::Audio;
        if self == Self::Exclude
            && matches!(
                status,
                Some("is_live" | "is_upcoming" | "post_live" | "was_live")
            )
        {
            return Disposition::Exclude;
        }
        if options.mode == Mode::Chat {
            return if !crate::replay_chat::is_youtube(item) {
                Disposition::Exclude
            } else if matches!(status, Some("is_live" | "is_upcoming" | "post_live")) {
                Disposition::Wait
            } else if item.replay_chat == Some(true)
                || (item.replay_chat.is_none() && status == Some("was_live"))
            {
                Disposition::Ready
            } else {
                Disposition::Exclude
            };
        }
        match status {
            Some("is_upcoming")
                if self == Self::OnAir
                    && supports_recording
                    && options.advanced.wait_for_video.is_some() =>
            {
                Disposition::Ready
            }
            Some("is_upcoming" | "post_live") => Disposition::Wait,
            Some("is_live") if self == Self::Replay || !supports_recording => Disposition::Wait,
            _ => Disposition::Ready,
        }
    }

    pub(crate) fn download_options(
        self,
        options: &DownloadOptions,
        media: &MediaItem,
    ) -> DownloadOptions {
        let mut options = options.clone();
        if self != Self::OnAir {
            options.record_live = false;
            options.advanced.live_from_start = false;
            options.advanced.wait_for_video = None;
        }
        if self != Self::OnAir || !crate::live_recording::is_live_candidate(media) {
            options.live_limit_seconds = None;
        }
        options
    }
}

pub(crate) fn keep_for_recheck(mut item: MediaItem) -> MediaItem {
    item.source_description = None;
    item.orientation = item.video_orientation();
    item.formats.clear();
    item.chapters.clear();
    item.subtitles.clear();
    item.link_times.clear();
    item
}
