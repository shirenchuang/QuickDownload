use crate::{
    audio_loudness::Target as LoudnessTarget,
    history_merge::{self, OutputTrack},
    model::audio_formats::{Format, Rate},
    pack_audio::Encoding,
    track_export,
};
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tokio::sync::watch;

pub(crate) struct Output {
    pub index: usize,
    pub name: String,
    pub channels: Option<u64>,
    pub encoding: Encoding,
    pub loudness: Option<LoudnessTarget>,
}

pub(crate) fn validate_format(
    format: &str,
    bitrate: u32,
    audio_quality: Option<u8>,
    loudness: Option<LoudnessTarget>,
) -> Result<(&'static Format, Option<Rate>), String> {
    let target = Format::find(if format == "editingWav" {
        "wav"
    } else {
        format
    })
    .ok_or("无法识别音轨导出格式。")?;
    if loudness.is_some() && matches!(format, "original" | "best") {
        return Err("统一响度需要指定导出格式，例如 WAV、MP3 或 FLAC。".into());
    }
    Ok((target, target.rate(bitrate, audio_quality)?))
}

pub(crate) fn track_encoding(
    format: &str,
    target: &Format,
    codec: Option<&str>,
    rate: Option<Rate>,
    loudness: Option<LoudnessTarget>,
) -> Encoding {
    if format == "editingWav" {
        return Encoding::editing_wav();
    }
    let codec = if loudness.is_some() { None } else { codec };
    let encoding = Encoding::for_stream(format, target, codec, rate);
    if loudness.is_some() {
        encoding.at_48khz()
    } else {
        encoding
    }
}

pub(crate) fn plan(
    tracks: &[OutputTrack],
    selected: &[usize],
    format: &str,
    bitrate: u32,
    audio_quality: Option<u8>,
    loudness: Option<LoudnessTarget>,
) -> Result<Vec<Output>, String> {
    let (target, rate) = validate_format(format, bitrate, audio_quality, loudness)?;
    let selected = track_export::select(tracks, selected, "audio", "音轨")?;
    Ok(selected
        .into_iter()
        .map(|track| {
            let encoding = track_encoding(format, target, track.codec.as_deref(), rate, loudness);
            Output {
                index: track.index,
                name: track_export::file_name(track, "音轨", encoding.extension),
                channels: track.channels,
                encoding,
                loudness,
            }
        })
        .collect())
}

pub(crate) async fn export(
    source: &Path,
    destination: &Path,
    outputs: &[Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let work = track_export::work_directory(source, destination, "音轨")?;
    export_in(source, work, outputs, ffmpeg, cancel).await
}

pub(crate) async fn export_in(
    source: &Path,
    work: TempDir,
    outputs: &[Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    history_merge::write_audio_tracks(source, work.path(), outputs, None, ffmpeg, cancel).await?;
    track_export::publish(
        work,
        outputs.iter().map(|output| output.name.as_str()),
        *cancel.borrow(),
        "音轨",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::{fs, process::Command};

    fn output(mut command: Command) -> Vec<u8> {
        let result = command.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    fn packet_hash(ffmpeg: &Path, source: &Path, index: usize) -> Vec<u8> {
        let mut command = Command::new(ffmpeg);
        command.args(["-v", "error", "-i"]).arg(source).args([
            "-map",
            &format!("0:{index}"),
            "-c",
            "copy",
            "-f",
            "hash",
            "-hash",
            "SHA256",
            "-",
        ]);
        output(command)
    }

    fn audio_spec(ffprobe: &Path, path: &Path) -> Value {
        let mut command = Command::new(ffprobe);
        command
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,sample_rate,channels,bits_per_sample",
                "-of",
                "json",
            ])
            .arg(path);
        let document: Value = serde_json::from_slice(&output(command)).unwrap();
        let streams = document["streams"].as_array().unwrap();
        assert_eq!(streams.len(), 1, "{document}");
        streams[0].clone()
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn measures_each_audio_track_before_normalizing_its_copy() {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let source = root.path().join("访谈双轨.mka");
        let mut generate = Command::new(ffmpeg);
        generate
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=44100:duration=3,volume=0.25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=44100:duration=3,volume=3",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=44100:cl=mono:d=3",
                "-map",
                "0:a",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:a",
                "flac",
                "-metadata",
                "REPLAYGAIN_TRACK_GAIN=-6 dB",
                "-metadata",
                "title=访谈",
            ])
            .arg(&source);
        output(generate);
        let original = fs::read(&source).unwrap();
        let media = history_merge::inspect_output(&source, ffprobe)
            .await
            .unwrap();
        assert!(plan(
            &media.tracks,
            &[0],
            "original",
            192,
            None,
            Some(LoudnessTarget::Podcast)
        )
        .is_err());

        let measure = |path: &Path| {
            let result = Command::new(ffmpeg)
                .args(["-nostdin", "-hide_banner", "-nostats", "-i"])
                .arg(path)
                .args(["-af", "loudnorm=print_format=json", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            let stderr = String::from_utf8(result.stderr).unwrap();
            let (_, tail) = stderr.rsplit_once('{').unwrap();
            let (report, _) = tail.split_once('}').unwrap();
            let report: Value = serde_json::from_str(&format!("{{{report}}}")).unwrap();
            (
                report["input_i"].as_str().unwrap().parse::<f64>().unwrap(),
                report["input_tp"].as_str().unwrap().parse::<f64>().unwrap(),
            )
        };
        let (_sender, mut cancel) = watch::channel(false);
        for (format, target, level) in [
            ("editingWav", LoudnessTarget::Podcast, -16.0),
            ("flac", LoudnessTarget::Broadcast, -23.0),
        ] {
            let tracks = plan(&media.tracks, &[0, 1], format, 192, None, Some(target)).unwrap();
            let folder = export(&source, root.path(), &tracks, ffmpeg, &mut cancel)
                .await
                .unwrap();
            for track in &tracks {
                let file = folder.join(&track.name);
                let (actual, peak) = measure(&file);
                assert!(
                    (actual - level).abs() <= 0.6 && peak <= -2.0,
                    "{path:?}: {actual} LUFS, {peak} dBTP",
                    path = file
                );
                let spec = audio_spec(ffprobe, &file);
                assert_eq!(spec["sample_rate"], "48000");
                let codec = if format == "flac" {
                    "flac"
                } else {
                    "pcm_s24le"
                };
                assert_eq!(spec["codec_name"], codec);
                if format == "flac" {
                    let mut probe = Command::new(ffprobe);
                    probe
                        .args([
                            "-v",
                            "error",
                            "-show_entries",
                            "format_tags:stream_tags",
                            "-of",
                            "json",
                        ])
                        .arg(&file);
                    let tags = String::from_utf8(output(probe)).unwrap();
                    assert!(
                        tags.contains("访谈") && !tags.to_ascii_lowercase().contains("replaygain"),
                        "{tags}"
                    );
                }
            }
        }
        let silent = plan(
            &media.tracks,
            &[2],
            "editingWav",
            192,
            None,
            Some(LoudnessTarget::Podcast),
        )
        .unwrap();
        let before = fs::read_dir(root.path()).unwrap().count();
        let error = export(&source, root.path(), &silent, ffmpeg, &mut cancel)
            .await
            .unwrap_err();
        assert!(error.contains("没有可测量的响度"));
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), before);
        assert_eq!(fs::read(source).unwrap(), original);
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn exports_selected_audio_with_packet_copy_and_editing_wav() {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let source = root.path().join("双语采访.mkv");
        let mut create = Command::new(ffmpeg);
        create.args([
            "-v", "error", "-nostdin", "-n",
            "-f", "lavfi", "-i", "color=black:size=160x90:rate=10:duration=1",
            "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=1",
            "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=44100:duration=1,pan=5.1|FL=c0|FR=c0|FC=c0|LFE=c0|BL=c0|BR=c0",
            "-map", "0:v:0", "-map", "1:a:0", "-map", "2:a:0",
            "-c:v", "ffv1", "-c:a:0", "aac", "-c:a:1", "flac",
            "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=fra",
            "-metadata", "title=Studio interviews",
        ]).arg(&source);
        output(create);
        let initial_bytes = fs::read(&source).unwrap();
        let tracks = history_merge::inspect_output(&source, ffprobe)
            .await
            .unwrap()
            .tracks;
        assert!(plan(&tracks, &[0], "original", 192, None, None).is_err());
        assert!(plan(&tracks, &[1, 1], "original", 192, None, None).is_err());
        assert!(plan(&tracks, &[1], "mp3", 768, None, None).is_err());
        assert!(plan(&tracks, &[1], "external-command", 192, None, None).is_err());
        let destination = root.path().join("exports");
        fs::create_dir(&destination).unwrap();
        let (_send, mut cancel) = watch::channel(false);

        let original = plan(&tracks, &[2, 1], "original", 192, None, None).unwrap();
        assert_eq!(original[0].name, "音轨 03 - fra.flac");
        assert_eq!(original[1].name, "音轨 02 - eng.m4a");
        let folder = export(&source, &destination, &original, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let aac = folder.join(&original[1].name);
        assert_eq!(
            packet_hash(ffmpeg, &source, 2),
            packet_hash(ffmpeg, &folder.join(&original[0].name), 0)
        );
        assert_eq!(
            packet_hash(ffmpeg, &source, 1),
            packet_hash(ffmpeg, &aac, 0)
        );

        let editing = plan(&tracks, &[1, 2], "editingWav", 192, None, None).unwrap();
        let wavs = export(&source, &destination, &editing, ffmpeg, &mut cancel)
            .await
            .unwrap();
        assert_ne!(folder, wavs);
        for (file, channels) in editing.iter().zip([1, 6]) {
            let spec = audio_spec(ffprobe, &wavs.join(&file.name));
            assert_eq!(spec["codec_name"], "pcm_s24le");
            assert_eq!(spec["sample_rate"], "48000");
            assert_eq!(spec["bits_per_sample"], 24);
            assert_eq!(spec["channels"], channels);
        }

        let selected = plan(&tracks, &[2], "mp3", 192, None, None).unwrap();
        let folder = export(&source, &destination, &selected, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let spec = audio_spec(ffprobe, &folder.join(&selected[0].name));
        assert_eq!(spec["codec_name"], "mp3");
        assert_eq!(spec["channels"], 2);

        let audio_only = history_merge::inspect_output(&aac, ffprobe)
            .await
            .unwrap()
            .tracks;
        for (format, codec) in [
            ("mp3", "mp3"),
            ("m4a", "aac"),
            ("aac", "aac"),
            ("opus", "opus"),
            ("vorbis", "vorbis"),
            ("flac", "flac"),
            ("alac", "alac"),
            ("wav", "pcm_s16le"),
            ("aiff", "pcm_s16be"),
        ] {
            let outputs = plan(&audio_only, &[0], format, 128, None, None).unwrap();
            let folder = export(&aac, &destination, &outputs, ffmpeg, &mut cancel)
                .await
                .unwrap_or_else(|error| panic!("{format}: {error}"));
            assert_eq!(
                audio_spec(ffprobe, &folder.join(&outputs[0].name))["codec_name"],
                codec,
                "{format}"
            );
        }

        for (format, codec) in [
            ("mp3", "mp3"),
            ("m4a", "aac"),
            ("aac", "aac"),
            ("vorbis", "vorbis"),
        ] {
            let mut sizes = Vec::new();
            for quality in [0, 10] {
                let tracks = plan(&audio_only, &[0], format, 192, Some(quality), None).unwrap();
                let folder = export(&aac, &destination, &tracks, ffmpeg, &mut cancel)
                    .await
                    .unwrap();
                let output = folder.join(&tracks[0].name);
                assert_eq!(
                    audio_spec(ffprobe, &output)["codec_name"],
                    codec,
                    "{format}"
                );
                sizes.push(fs::metadata(output).unwrap().len());
            }
            assert!(sizes[0] > sizes[1], "{format}: {sizes:?}");
        }
        assert!(plan(&audio_only, &[0], "opus", 192, Some(0), None).is_err());
        assert!(plan(&audio_only, &[0], "mp3", 192, Some(11), None).is_err());

        let before = fs::read_dir(&destination).unwrap().count();
        assert!(export(
            &root.path().join("gone.mkv"),
            &destination,
            &editing,
            ffmpeg,
            &mut cancel
        )
        .await
        .is_err());
        let (_send, mut stopped) = watch::channel(true);
        assert!(
            export(&source, &destination, &editing, ffmpeg, &mut stopped)
                .await
                .is_err()
        );
        assert_eq!(fs::read_dir(destination).unwrap().count(), before);
        assert_eq!(fs::read(source).unwrap(), initial_bytes);
    }
}
