use super::Update;
use crate::model::{DownloadStep, DownloadStepKind, TrackPosition};
use serde::Deserialize;
use serde_json::Value;

pub(super) const STREAMS_PREFIX: &str = "QD_STREAMS ";
pub(super) const STREAMS_TEMPLATE: &str =
    "before_dl:QD_STREAMS %(requested_formats.:.{format_id})j";
pub(super) const TRANSFER_PREFIX: &str = "QD_PROGRESS ";
pub(super) const TRANSFER_TEMPLATE: &str = concat!(
    r#"download:QD_PROGRESS {"info":%(info.{format_id,vcodec,acodec,ext,protocol})j,"#,
    r#""progress":%(progress.{status,downloaded_bytes,total_bytes,total_bytes_estimate,speed,eta})j}"#,
);
pub(super) const PROCESS_STARTED_PREFIX: &str = "QD_PROCESS started ";
pub(super) const PROCESS_TEMPLATE: &str =
    "postprocess:QD_PROCESS %(progress.status)s %(progress.postprocessor)s";

#[derive(Deserialize)]
struct SelectedTrack {
    format_id: String,
}

#[derive(Default)]
pub(super) struct Reporter {
    selected: Vec<SelectedTrack>,
}

impl Reporter {
    pub(super) fn select(&mut self, report: &str) {
        self.selected = serde_json::from_str(report).unwrap_or_default();
    }

    pub(super) fn transfer(&self, report: &str) -> Option<Update> {
        let report: Value = serde_json::from_str(report).ok()?;
        let progress = &report["progress"];
        if progress["status"] != "downloading" {
            return None;
        }
        let info = &report["info"];
        let id = info["format_id"].as_str();
        let track = (self.selected.len() > 1)
            .then(|| {
                self.selected
                    .iter()
                    .position(|track| Some(track.format_id.as_str()) == id)
            })
            .flatten()
            .map(|index| TrackPosition {
                index: index + 1,
                total: self.selected.len(),
            });
        let kind = match (info["vcodec"].as_str(), info["acodec"].as_str()) {
            (Some("none"), Some(codec)) if codec != "none" => Some(DownloadStepKind::Audio),
            (Some("none"), None)
                if info["protocol"]
                    .as_str()
                    .is_some_and(|value| value.starts_with("m3u8")) =>
            {
                Some(DownloadStepKind::Audio)
            }
            (Some(codec), Some("none")) if codec != "none" => Some(DownloadStepKind::Video),
            _ if id.is_none()
                && matches!(
                    info["ext"].as_str(),
                    Some(
                        "vtt"
                            | "srt"
                            | "ass"
                            | "ssa"
                            | "ttml"
                            | "dfxp"
                            | "json3"
                            | "srv1"
                            | "srv2"
                            | "srv3"
                            | "lrc"
                    )
                ) =>
            {
                Some(DownloadStepKind::Subtitle)
            }
            _ if track.is_some() => Some(DownloadStepKind::Track),
            _ => None,
        };
        let total = progress["total_bytes"]
            .as_f64()
            .or_else(|| progress["total_bytes_estimate"].as_f64());
        Some(Update::Transfer {
            progress: progress["downloaded_bytes"]
                .as_f64()
                .zip(total)
                .filter(|(_, total)| *total > 0.0)
                .map(|(bytes, total)| (100.0 * bytes / total).clamp(0.0, 100.0)),
            speed: progress["speed"].as_f64(),
            eta: progress["eta"].as_f64(),
            step: kind.map(|kind| DownloadStep { kind, track }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_and_current_track_are_distinct_from_single_file_progress() {
        let mut reporter = Reporter::default();
        reporter
            .select(r#"[{"format_id":"video"},{"format_id":"sound-a"},{"format_id":"sound-b"}]"#);
        let sound = reporter.transfer(
            r#"{"info":{"format_id":"sound-b","vcodec":"none","acodec":"opus"},
            "progress":{"status":"downloading","downloaded_bytes":20,"total_bytes_estimate":80}}"#,
        );
        assert!(matches!(
            sound,
            Some(Update::Transfer {
                progress: Some(25.0),
                step: Some(DownloadStep {
                    kind: DownloadStepKind::Audio,
                    track: Some(TrackPosition { index: 3, total: 3 }),
                }),
                ..
            })
        ));
        let subtitle =
            reporter.transfer(r#"{"info":{"ext":"vtt"},"progress":{"status":"downloading"}}"#);
        assert!(matches!(
            subtitle,
            Some(Update::Transfer {
                progress: None,
                step: Some(DownloadStep {
                    kind: DownloadStepKind::Subtitle,
                    track: None
                }),
                ..
            })
        ));
        reporter.select("[]");
        let single = reporter
            .transfer(r#"{"info":{"format_id":"mp4"},"progress":{"status":"downloading"}}"#);
        assert!(matches!(single, Some(Update::Transfer { step: None, .. })));
    }
}
