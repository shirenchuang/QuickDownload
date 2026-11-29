use crate::{
    automatic_transcription::SourceStamp,
    history_merge::{self, OutputTrack},
    output_inventory::{self, Review, SUBTITLE_PREVIEW_BYTES},
    track_export,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::{watch, Semaphore};

static PREVIEW_SLOTS: Semaphore = Semaphore::const_new(2);

#[derive(Clone, Copy, Deserialize, Serialize)]
pub(crate) struct PreviewedTrack {
    pub(crate) index: usize,
    stamp: SourceStamp,
}

impl PreviewedTrack {
    fn stamp(source: &Path) -> Option<SourceStamp> {
        let metadata = fs::symlink_metadata(source).ok()?;
        metadata
            .is_file()
            .then(|| SourceStamp::from_metadata(&metadata))
            .flatten()
    }

    pub(crate) fn verify(self, source: &Path) -> Result<(), String> {
        if Self::stamp(source) != Some(self.stamp) {
            return Err("成品文件已变更，请重新读取内嵌字幕后再截取。".into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub(crate) struct Preview {
    #[serde(flatten)]
    review: Review,
    pub(crate) selection: PreviewedTrack,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    Original,
    Srt,
    Vtt,
    Ass,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Support {
    original: &'static str,
    pub(crate) text: bool,
}

pub(crate) fn support(codec: &str) -> Option<Support> {
    let (original, text) = match codec {
        "ass" => ("ass", true),
        "subrip" => ("srt", true),
        "webvtt" => ("vtt", true),
        "mov_text" | "text" | "eia_608" | "jacosub" | "microdvd" | "mpl2" | "pjs" | "realtext"
        | "sami" | "stl" | "subviewer" | "subviewer1" | "vplayer" => ("srt", true),
        "hdmv_pgs_subtitle" => ("sup", false),
        "dvd_subtitle" | "dvb_subtitle" => ("mks", false),
        _ => return None,
    };
    Some(Support { original, text })
}

pub(crate) struct Output {
    pub index: usize,
    pub name: String,
    pub encoder: &'static str,
    pub muxer: &'static str,
}

fn output_for(track: &OutputTrack, format: Format) -> Option<Output> {
    let support = track.subtitle_export?;
    let extension = match format {
        Format::Original => support.original,
        Format::Srt if support.text => "srt",
        Format::Vtt if support.text => "vtt",
        Format::Ass if support.text => "ass",
        _ => return None,
    };
    let muxer = match extension {
        "vtt" => "webvtt",
        "mks" => "matroska",
        found => found,
    };
    let encoder = match (track.codec.as_deref(), extension) {
        (Some("ass"), "ass")
        | (Some("subrip"), "srt")
        | (Some("webvtt"), "vtt")
        | (_, "mks" | "sup") => "copy",
        (_, "srt") => "subrip",
        _ => muxer,
    };
    Some(Output {
        index: track.index,
        name: track_export::file_name(track, "字幕", extension),
        encoder,
        muxer,
    })
}

pub(crate) fn plan(
    tracks: &[OutputTrack],
    selected: &[usize],
    format: Format,
) -> Result<Vec<Output>, String> {
    track_export::select(tracks, selected, "subtitle", "字幕")?
        .into_iter()
        .map(|track| {
            output_for(track, format).ok_or_else(|| {
                format!(
                    "第 {} 条轨道无法按所选格式导出，请重新核对成品。",
                    track.index.saturating_add(1)
                )
            })
        })
        .collect()
}

pub(crate) async fn export(
    source: &Path,
    destination: &Path,
    outputs: &[Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    let work = track_export::work_directory(source, destination, "字幕")?;
    export_in(source, work, outputs, ffmpeg, cancel).await
}

pub(crate) async fn export_in(
    source: &Path,
    work: TempDir,
    outputs: &[Output],
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    history_merge::write_subtitle_tracks(source, work.path(), outputs, ffmpeg, cancel).await?;
    track_export::publish(
        work,
        outputs.iter().map(|output| output.name.as_str()),
        *cancel.borrow(),
        "字幕",
    )
}

pub(crate) async fn preview(
    source: &Path,
    index: usize,
    ffmpeg: &Path,
    ffprobe: &Path,
) -> Result<Preview, String> {
    let _slot = PREVIEW_SLOTS
        .try_acquire()
        .map_err(|_| "正在读取其他字幕，请稍后重试。")?;
    tokio::time::timeout(Duration::from_secs(25), async {
        let stamp = PreviewedTrack::stamp(source).ok_or("无法核对视频文件，请刷新成品清单。")?;
        let selection = PreviewedTrack { index, stamp };
        let (_active, mut cancel) = watch::channel(false);
        let media = history_merge::inspect_output_cancellable(source, ffprobe, &mut cancel).await?;
        let track = media
            .tracks
            .iter()
            .find(|track| track.index == index && track.kind == "subtitle")
            .and_then(|track| output_for(track, Format::Srt))
            .ok_or("该轨道没有可预览的文字字幕。")?;
        let name = track.name.clone();
        let work = tempfile::tempdir().map_err(|_| "无法创建字幕预览的临时目录。")?;
        history_merge::write_subtitle_tracks_with_limit(
            source,
            work.path(),
            &[track],
            ffmpeg,
            &mut cancel,
            Some(SUBTITLE_PREVIEW_BYTES + 1),
        )
        .await?;
        selection.verify(source)?;
        let review = output_inventory::subtitle_preview(&work.path().join(name))?;
        Ok(Preview { review, selection })
    })
    .await
    .map_err(|_| "读取内嵌字幕超时。可尝试导出这条字幕。")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn run_ffmpeg(ffmpeg: &Path, arguments: impl FnOnce(&mut Command)) {
        let mut command = Command::new(ffmpeg);
        command.args(["-v", "error", "-nostdin", "-n"]);
        arguments(&mut command);
        let out = command.output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn bitmap_fixture(path: &Path) {
        // A two-pixel caption at 1s and a clear command at 2s. PGS timestamps use 90 kHz.
        fn segment(bytes: &mut Vec<u8>, pts: u32, kind: u8, data: &[u8]) {
            bytes.extend(b"PG");
            bytes.extend(pts.to_be_bytes());
            bytes.extend(pts.to_be_bytes());
            bytes.push(kind);
            bytes.extend((data.len() as u16).to_be_bytes());
            bytes.extend(data);
        }
        let mut bytes = Vec::new();
        for (kind, data) in [
            (
                0x16,
                &[
                    7, 128, 4, 56, 16, 0, 1, 128, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0,
                ][..],
            ),
            (0x17, &[1, 0, 0, 0, 0, 0, 0, 2, 0, 2][..]),
            (0x14, &[0, 0, 0, 16, 128, 128, 0, 1, 235, 128, 128, 255][..]),
            (
                0x15,
                &[0, 0, 0, 192, 0, 0, 12, 0, 2, 0, 2, 1, 1, 0, 0, 1, 1, 0, 0][..],
            ),
            (0x80, &[][..]),
        ] {
            segment(&mut bytes, 90_000, kind, data);
        }
        segment(
            &mut bytes,
            180_000,
            0x16,
            &[7, 128, 4, 56, 16, 0, 2, 0, 0, 0, 0],
        );
        segment(&mut bytes, 180_000, 0x80, &[]);
        fs::write(path, bytes).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn exports_text_and_bitmap_tracks_without_rewriting_source() {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let timed = root.path().join("captions.srt");
        fs::write(
            &timed,
            "1\n00:00:01,250 --> 00:00:02,500\nEnglish caption\n",
        )
        .unwrap();
        let styled = root.path().join("captions.ass");
        fs::write(&styled, concat!(
            "[Script Info]\nScriptType: v4.00+\nPlayResX: 160\nPlayResY: 90\n",
            "[V4+ Styles]\n",
            "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n",
            "Style: Bright,Arial,23,&H00FFFF00,&H000000FF,&H00000000,&H00000000,-1,0,0,0,100,100,0,0,1,1,0,2,10,10,10,1\n",
            "[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
            "Dialogue: 0,0:00:01.50,0:00:03.00,Bright,,0,0,0,,Bonjour\n",
        )).unwrap();
        let bitmap = root.path().join("captions.sup");
        bitmap_fixture(&bitmap);
        let source = root.path().join("多语种成品.mkv");
        run_ffmpeg(ffmpeg, |command| {
            command
                .args([
                    "-copyts",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=160x90:rate=10:duration=4",
                ])
                .arg("-i")
                .arg(&timed)
                .arg("-i")
                .arg(&styled)
                .arg("-i")
                .arg(&bitmap)
                .args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:s:0",
                    "-map",
                    "2:s:0",
                    "-map",
                    "3:s:0",
                    "-map",
                    "3:s:0",
                    "-map",
                    "3:s:0",
                    "-c:v",
                    "ffv1",
                    "-c:s",
                    "copy",
                    "-c:s:3",
                    "dvdsub",
                    "-c:s:4",
                    "dvbsub",
                    "-metadata:s:s:0",
                    "language=eng",
                    "-metadata:s:s:1",
                    "language=fra",
                ])
                .arg(&source);
        });
        let untouched = fs::read(&source).unwrap();
        let media = history_merge::inspect_output(&source, ffprobe)
            .await
            .unwrap();
        for (index, start, end, text) in [
            (1, 1250, 2500, "English caption"),
            (2, 1500, 3000, "Bonjour"),
        ] {
            let preview =
                serde_json::to_value(preview(&source, index, ffmpeg, ffprobe).await.unwrap())
                    .unwrap();
            assert_eq!(preview["truncated"], false);
            assert_eq!(
                preview["cues"],
                serde_json::json!([
                    {"startMillis": start, "endMillis": end, "text": text}
                ])
            );
        }
        for index in [0, 3, 999] {
            assert!(preview(&source, index, ffmpeg, ffprobe).await.is_err());
        }
        let destination = root.path().join("exports");
        fs::create_dir(&destination).unwrap();
        assert!(plan(&media.tracks, &[0], Format::Original).is_err());
        assert!(plan(&media.tracks, &[2, 2], Format::Original).is_err());
        assert!(plan(&media.tracks, &[1, 3], Format::Srt).is_err());
        let outputs = plan(&media.tracks, &[2, 1, 3, 4, 5], Format::Original).unwrap();
        assert_eq!(outputs[0].name, "字幕 03 - fra.ass");
        let (_send, mut cancel) = watch::channel(false);
        let folder = export(&source, &destination, &outputs, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let ass = fs::read_to_string(folder.join(&outputs[0].name)).unwrap();
        assert!(
            ass.contains("Style: Bright") && ass.contains("Bonjour") && ass.contains("0:00:01.50")
        );
        let srt = fs::read_to_string(folder.join(&outputs[1].name)).unwrap();
        assert!(srt.contains("00:00:01,250 --> 00:00:02,500") && srt.contains("English caption"));
        let sup = fs::read(folder.join(&outputs[2].name)).unwrap();
        assert_eq!(sup, fs::read(bitmap).unwrap());
        for (index, codec) in [(3, "dvd_subtitle"), (4, "dvb_subtitle")] {
            let file = folder.join(&outputs[index].name);
            let probe = history_merge::inspect_output(&file, ffprobe).await.unwrap();
            assert_eq!(probe.tracks[0].codec.as_deref(), Some(codec));
        }

        let converted = plan(&media.tracks, &[1, 2], Format::Vtt).unwrap();
        let another = export(&source, &destination, &converted, ffmpeg, &mut cancel)
            .await
            .unwrap();
        assert_ne!(another, folder);
        for (i, caption) in ["English caption", "Bonjour"].into_iter().enumerate() {
            let output = fs::read_to_string(another.join(&converted[i].name)).unwrap();
            assert!(output.starts_with("WEBVTT") && output.contains(caption));
        }
        assert_eq!(fs::read(&source).unwrap(), untouched);
        assert_eq!(
            fs::read_to_string(folder.join(&outputs[0].name)).unwrap(),
            ass
        );

        verify_batch_subtitle_export(&source, &destination, &tools, &sup).await;

        let mov = root.path().join("timed-text.mp4");
        run_ffmpeg(ffmpeg, |command| {
            command
                .arg("-i")
                .arg(&source)
                .args([
                    "-map", "0:v:0", "-map", "0:s:0", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                    "-c:s", "mov_text",
                ])
                .arg(&mov);
        });
        let media = history_merge::inspect_output(&mov, ffprobe).await.unwrap();
        let embedded =
            serde_json::to_value(preview(&mov, 1, ffmpeg, ffprobe).await.unwrap()).unwrap();
        assert_eq!(embedded["cues"][0]["startMillis"], 1250);
        assert_eq!(embedded["cues"][0]["text"], "English caption");
        let outputs = plan(&media.tracks, &[1], Format::Original).unwrap();
        assert!(outputs[0].name.ends_with(".srt"));
        let folder = export(&mov, &destination, &outputs, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let timed = fs::read_to_string(folder.join(&outputs[0].name)).unwrap();
        assert!(timed.contains("00:00:01,250 --> 00:00:02,500"));

        let webm = root.path().join("captions.webm");
        run_ffmpeg(ffmpeg, |command| {
            command
                .arg("-i")
                .arg(&source)
                .arg("-i")
                .arg(another.join(&converted[0].name))
                .args([
                    "-map",
                    "0:v:0",
                    "-map",
                    "1:s:0",
                    "-c:v",
                    "libvpx-vp9",
                    "-c:s",
                    "copy",
                ])
                .arg(&webm);
        });
        let webm_tracks = history_merge::inspect_output(&webm, ffprobe)
            .await
            .unwrap()
            .tracks;
        let vtt = plan(&webm_tracks, &[1], Format::Original).unwrap();
        let folder = export(&webm, &destination, &vtt, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let subtitle = fs::read_to_string(folder.join(&vtt[0].name)).unwrap();
        assert!(
            subtitle.ends_with("English caption\n") && subtitle.contains("00:01.250 --> 00:02.500")
        );

        let ass = plan(&webm_tracks, &[1], Format::Ass).unwrap();
        let folder = export(&webm, &destination, &ass, ffmpeg, &mut cancel)
            .await
            .unwrap();
        let subtitle = fs::read_to_string(folder.join(&ass[0].name)).unwrap();
        assert!(subtitle.contains("[V4+ Styles]") && subtitle.contains("English caption"));

        let before = fs::read_dir(&destination).unwrap().count();
        assert!(export(
            &root.path().join("gone.mp4"),
            &destination,
            &outputs,
            ffmpeg,
            &mut cancel
        )
        .await
        .is_err());
        let (_send, mut cancelled) = watch::channel(true);
        assert!(export(&mov, &destination, &outputs, ffmpeg, &mut cancelled)
            .await
            .is_err());
        assert_eq!(fs::read_dir(destination).unwrap().count(), before);
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn previews_only_a_bounded_excerpt_of_large_embedded_subtitles() {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let subtitles = root.path().join("long.srt");
        let body = "字幕 ".repeat(1000);
        let content: String = (1..=120)
            .map(|index| {
                format!(
                    "{index}\n00:00:00,{index:03} --> 00:00:00,{end:03}\n{body}\n\n",
                    end = index + 1
                )
            })
            .collect();
        fs::write(&subtitles, content).unwrap();
        let source = root.path().join("long.mkv");
        run_ffmpeg(ffmpeg, |command| {
            command
                .arg("-i")
                .arg(&subtitles)
                .args(["-c:s", "copy"])
                .arg(&source);
        });
        let result =
            serde_json::to_value(preview(&source, 0, ffmpeg, ffprobe).await.unwrap()).unwrap();
        assert_eq!(result["truncated"], true);
        assert!(result["text"].as_str().unwrap().len() <= SUBTITLE_PREVIEW_BYTES);
        let cues = result["cues"].as_array().unwrap();
        assert!(!cues.is_empty());
        assert!(cues.len() < 120);
        assert_eq!(cues[0]["startMillis"], 1);
    }

    async fn verify_batch_subtitle_export(
        source: &Path,
        destination: &Path,
        tools: &crate::engine::Tools,
        sup: &[u8],
    ) {
        use crate::{
            batch_media,
            batch_track_export::{self, ExportOptions, TrackOptions},
            model::Settings,
            queue::Queue,
        };
        use serde_json::json;

        let queue = Queue::open(
            &destination.join("queue.sqlite3"),
            Settings {
                destination: destination.to_string_lossy().into_owned(),
                concurrency: 2,
                folder_by: Default::default(),
                connection: Default::default(),
                transcription: Default::default(),
            },
            tools.clone(),
        )
        .unwrap();
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let (picked, local) = batch_media::discover_local(vec![source.to_path_buf()]).unwrap();
        let settings = |format, tracks, languages: &[&str]| -> TrackOptions {
            serde_json::from_value(
                json!({"kind":"subtitle", "format":format, "tracks":tracks, "languages":languages}),
            )
            .unwrap()
        };
        assert!(settings("srt", "all", &["fr", "fra"]).validate().is_err());

        for (format, tracks, languages, expected) in [
            ("original", "all", [].as_slice(), 5),
            ("vtt", "all", [].as_slice(), 2),
            ("original", "default", ["fr"].as_slice(), 1),
        ] {
            let sources = serde_json::from_value(json!([&picked.files[0].source])).unwrap();
            let (_sender, cancel) = watch::channel(false);
            let receipt = batch_track_export::export(
                &queue,
                sources,
                ExportOptions {
                    destination,
                    tracks: settings(format, tracks, languages),
                    ffmpeg,
                    ffprobe,
                    local: &local,
                },
                cancel,
                |_| {},
            )
            .await
            .unwrap();
            let directory = PathBuf::from(receipt.directory.as_deref().unwrap());
            let receipt = serde_json::to_value(receipt).unwrap();
            let outcome = &receipt["results"][0];
            let files = outcome["files"].as_array().unwrap();
            assert_eq!(files.len(), expected);
            if format == "vtt" {
                assert_eq!(outcome["skipped"], 3);
                assert!(
                    fs::read_to_string(directory.join(files[0].as_str().unwrap()))
                        .unwrap()
                        .contains("English caption")
                );
            } else if tracks == "all" {
                assert_eq!(
                    fs::read(directory.join(files[2].as_str().unwrap())).unwrap(),
                    sup
                );
            } else {
                assert!(files[0].as_str().unwrap().ends_with("字幕 03 - fra.ass"));
            }
        }
    }
}
