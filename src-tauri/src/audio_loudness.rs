use serde::{Deserialize, Serialize};
use std::fmt::Write;
use tokio::process::Command;

pub(crate) const PLAYBACK_GAIN_TAGS: &[&str] = &[
    "replaygain_track_gain",
    "replaygain_track_peak",
    "replaygain_album_gain",
    "replaygain_album_peak",
    "replaygain_reference_loudness",
    "r128_track_gain",
    "r128_album_gain",
    "iTunNORM",
];

pub(crate) fn clear_playback_gain(command: &mut Command) {
    for key in PLAYBACK_GAIN_TAGS {
        let empty = format!("{key}=");
        command.args(["-metadata", &empty, "-metadata:s:a:0", &empty]);
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Target {
    Podcast,
    Broadcast,
}

#[derive(Deserialize)]
struct Measurement {
    input_i: String,
    input_tp: String,
    input_lra: String,
    input_thresh: String,
    target_offset: String,
}

impl Target {
    fn filter(self, stereo: bool) -> String {
        let level = match self {
            Self::Podcast => -16,
            Self::Broadcast => -23,
        };
        let channels = if stereo {
            "aformat=channel_layouts=stereo,"
        } else {
            ""
        };
        // Allow headroom for the encoded file's true peak.
        format!("{channels}loudnorm=I={level}:TP=-2:LRA=11")
    }

    pub(crate) fn measure(self, stereo: bool) -> String {
        format!("{}:print_format=json", self.filter(stereo))
    }

    pub(crate) fn apply(self, stderr: &[u8], stereo: bool) -> Result<String, String> {
        let stderr = String::from_utf8_lossy(stderr);
        let measurement = stderr
            .rsplit_once('{')
            .and_then(|(_, tail)| {
                let report = tail.split_once('}')?.0;
                serde_json::from_str::<Measurement>(&format!("{{{report}}}")).ok()
            })
            .ok_or("无法读取音轨的响度测量结果。")?;
        let mut filter = self.filter(stereo);
        for (name, value) in [
            ("measured_I", measurement.input_i),
            ("measured_TP", measurement.input_tp),
            ("measured_LRA", measurement.input_lra),
            ("measured_thresh", measurement.input_thresh),
            ("offset", measurement.target_offset),
        ] {
            let value = value
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .ok_or("音轨没有可测量的响度。可关闭统一响度后导出。")?;
            let _ = write!(filter, ":{name}={value}");
        }
        filter.push_str(":linear=true");
        Ok(filter)
    }
}
