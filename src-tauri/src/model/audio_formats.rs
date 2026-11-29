//! yt-dlp target names can differ from the file extension and underlying FFmpeg codec.

#[derive(Clone, Copy)]
pub(crate) enum Rate {
    Bitrate(u32),
    Quality(u8),
}

impl Rate {
    pub(crate) fn ffmpeg(self, encoder: &str) -> (&'static str, String) {
        match self {
            Self::Bitrate(bitrate) => ("-b:a", format!("{bitrate}k")),
            Self::Quality(quality) => {
                // Match yt-dlp's 0 (highest) to 10 (lowest) scale for each encoder.
                let encoder_quality = match encoder {
                    "libmp3lame" => quality.to_string(),
                    "libvorbis" => (10 - quality).to_string(),
                    "aac" => format!("{:.2}", (400 - 39 * u32::from(quality)) as f64 / 100.0),
                    _ => unreachable!("validated VBR encoder"),
                };
                ("-q:a", encoder_quality)
            }
        }
    }
}

pub(crate) struct Format {
    name: &'static str,
    pub(crate) extension: Option<&'static str>,
    pub(crate) bitrate: bool,
    pub(crate) cover: bool,
}

impl Format {
    pub(crate) fn find(name: &str) -> Option<&'static Self> {
        FORMATS.iter().find(|format| format.name == name)
    }

    pub(crate) fn rate(&self, bitrate: u32, quality: Option<u8>) -> Result<Option<Rate>, String> {
        if let Some(quality) = quality {
            if !matches!(self.name, "mp3" | "m4a" | "aac" | "vorbis") {
                return Err("此音频格式使用自己的编码方式，无法选择 VBR 质量档。".into());
            }
            if quality > 10 {
                return Err("VBR 音频质量须在 0 到 10 之间。".into());
            }
            return Ok(Some(Rate::Quality(quality)));
        }
        if !self.bitrate {
            return Ok(None);
        }
        if !(32..=512).contains(&bitrate) {
            return Err("音频码率须在 32 到 512 kbps 之间。".into());
        }
        Ok(Some(Rate::Bitrate(bitrate)))
    }

    pub(crate) fn arguments(&self, rate: Option<Rate>, embed_metadata: bool) -> Vec<String> {
        if self.name == "original" {
            return Vec::new();
        }
        // yt-dlp exposes AIFF as a recode container but not as an extract-audio target.
        // Use its WAV extraction, then convert the PCM to AIFF before publishing.
        let target = if self.name == "aiff" {
            "wav"
        } else {
            self.name
        };
        let mut args = vec![
            "--extract-audio".into(),
            "--audio-format".into(),
            target.into(),
        ];
        if let Some(rate) = rate {
            let quality = match rate {
                Rate::Bitrate(bitrate) => format!("{bitrate}K"),
                Rate::Quality(quality) => quality.to_string(),
            };
            args.extend(["--audio-quality".into(), quality]);
        }
        match self.name {
            "m4a" | "best" => {
                // The MOV muxer adds aac_adtstoasc when the packets have ADTS headers.
                // Forcing it on AAC from an ISMA container can discard the entire stream.
                args.extend([
                    "--postprocessor-args".into(),
                    "ExtractAudio+ffmpeg_o:-bsf:a null".into(),
                ]);
            }
            "aac" => {
                // Pinned yt-dlp may label either ADTS or MP4 as M4A in AAC mode.
                // Normalize both cases into an actual ADTS .aac file.
                args.extend(["--remux-video".into(), "m4a>aac".into()]);
            }
            "alac" => {
                // Some yt-dlp versions drop the ALAC encoder argument while preparing quality flags.
                args.extend([
                    "--postprocessor-args".into(),
                    "ExtractAudio+ffmpeg_o:-c:a alac".into(),
                ]);
            }
            "aiff" => {
                args.extend(["--recode-video".into(), "wav>aiff".into()]);
            }
            _ => {}
        }
        args.extend(self.metadata_arguments(embed_metadata));
        args
    }

    pub(crate) fn metadata_arguments(&self, enabled: bool) -> Vec<String> {
        if enabled && matches!(self.name, "aac" | "aiff") {
            vec![
                "--postprocessor-args".into(),
                "Metadata+ffmpeg_o:-write_id3v2 1".into(),
            ]
        } else {
            Vec::new()
        }
    }
}

const FORMATS: &[Format] = &[
    Format {
        name: "mp3",
        extension: Some("mp3"),
        bitrate: true,
        cover: true,
    },
    Format {
        name: "m4a",
        extension: Some("m4a"),
        bitrate: true,
        cover: true,
    },
    Format {
        name: "aac",
        extension: Some("aac"),
        bitrate: true,
        cover: false,
    },
    Format {
        name: "opus",
        extension: Some("opus"),
        bitrate: true,
        cover: true,
    },
    Format {
        name: "vorbis",
        extension: Some("ogg"),
        bitrate: true,
        cover: true,
    },
    Format {
        name: "flac",
        extension: Some("flac"),
        bitrate: false,
        cover: true,
    },
    Format {
        name: "alac",
        extension: Some("m4a"),
        bitrate: false,
        cover: true,
    },
    Format {
        name: "wav",
        extension: Some("wav"),
        bitrate: false,
        cover: false,
    },
    Format {
        name: "aiff",
        extension: Some("aiff"),
        bitrate: false,
        cover: false,
    },
    Format {
        name: "best",
        extension: None,
        bitrate: false,
        cover: false,
    },
    Format {
        name: "original",
        extension: None,
        bitrate: false,
        cover: false,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respecifies_native_audio_containers_without_forcing_lossless_bitrates() {
        for (name, extension, bitrate, cover) in [
            ("aac", "aac", true, false),
            ("alac", "m4a", false, true),
            ("vorbis", "ogg", true, true),
            ("aiff", "aiff", false, false),
        ] {
            let format = Format::find(name).unwrap();
            assert_eq!(format.extension, Some(extension));
            assert_eq!(format.cover, cover);
            assert_eq!(
                format
                    .arguments(format.rate(192, None).unwrap(), false)
                    .iter()
                    .any(|arg| arg == "192K"),
                bitrate
            );
        }
        assert!(Format::find("original")
            .unwrap()
            .arguments(None, false)
            .is_empty());
        assert!(Format::find("invalid").is_none());
    }

    #[test]
    fn quality_targets_use_matching_yt_dlp_and_ffmpeg_scales() {
        for (name, encoder, high, mid, low) in [
            ("mp3", "libmp3lame", "0", "5", "10"),
            ("m4a", "aac", "4.00", "2.05", "0.10"),
            ("aac", "aac", "4.00", "2.05", "0.10"),
            ("vorbis", "libvorbis", "10", "5", "0"),
        ] {
            let format = Format::find(name).unwrap();
            for (quality, expected) in [(0, high), (5, mid), (10, low)] {
                let rate = format.rate(192, Some(quality)).unwrap();
                assert!(format
                    .arguments(rate, false)
                    .windows(2)
                    .any(|args| args == ["--audio-quality", &quality.to_string()]));
                assert_eq!(rate.unwrap().ffmpeg(encoder), ("-q:a", expected.to_owned()));
            }
            assert!(format.rate(192, Some(11)).is_err());
        }
        for name in ["opus", "flac", "wav", "original", "best"] {
            assert!(Format::find(name).unwrap().rate(192, Some(0)).is_err());
        }
    }
}
