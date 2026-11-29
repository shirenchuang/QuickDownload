use super::{staging_dir, Tools};
use crate::{
    connection::{Connection, HlsDownloader},
    model::{Mode, Settings, Status},
    queue::Queue,
    smoke::options,
};
use serde_json::Value;
use std::{path::PathBuf, process::Command, time::Duration};

#[test]
fn detects_a_skipped_fragment_without_counting_retries_or_failures() {
    for report in [
        "[download] Skipping fragment 2 ...",
        "[download] HTTP Error 404: Not Found; Skipping fragment 125 ...",
    ] {
        assert!(super::reports_skipped_fragment(report), "{report}");
    }
    for report in [
        "[download] Got error: HTTP Error 404: Not Found. Retrying fragment 2 ...",
        "ERROR: fragment 2 not found, unable to continue",
        "[download] Skipping fragment other ...",
        "[download] Skipping fragment 2 ... continuing elsewhere",
    ] {
        assert!(!super::reports_skipped_fragment(report), "{report}");
    }
}

#[test]
#[ignore = "requires bundled tools and a running tests/transfer_fixture.py server"]
fn real_hls_downloader_selection_preserves_playable_mp4_and_clip_priority() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let ffmpeg = tools.ffmpeg.clone().expect("bundled FFmpeg");
        let ffprobe = tools.ffprobe.clone().expect("bundled ffprobe");
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let id = uuid::Uuid::new_v4();
        let cases = [
            (
                "native",
                HlsDownloader::Native,
                false,
                false,
                "nativeSegmentTimes",
            ),
            (
                "ffmpeg",
                HlsDownloader::Ffmpeg,
                false,
                false,
                "ffmpegSegmentTimes",
            ),
            (
                "clip",
                HlsDownloader::Native,
                false,
                true,
                "ffmpegSegmentTimes",
            ),
            (
                "native-split",
                HlsDownloader::Native,
                true,
                false,
                "nativeSegmentTimes",
            ),
            (
                "ffmpeg-split",
                HlsDownloader::Ffmpeg,
                true,
                false,
                "ffmpegSegmentTimes",
            ),
        ];
        let inputs = cases
            .iter()
            .map(|(name, _, split, _, _)| {
                let playlist = if *split {
                    "hls-backend-master"
                } else {
                    "hls-backend"
                };
                format!("{base}/{playlist}.m3u8?run={id}-{name}")
            })
            .collect();
        let analysis = tools.analyze(inputs, &settings.connection).await.unwrap();
        assert_eq!(analysis.items.len(), cases.len(), "{:?}", analysis.warnings);

        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        queue.set_archive_skipping(false).unwrap();
        queue.set_paused(true).unwrap();
        for ((_, downloader, _, clip, _), item) in cases.iter().zip(analysis.items) {
            let mut recipe = options(Mode::Video);
            recipe.transfer.hls_downloader = Some(*downloader);
            if *clip {
                recipe.start = Some(2.0);
                recipe.end = Some(4.0);
            }
            assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let tasks = queue.snapshot().tasks;
                for task in &tasks {
                    assert_ne!(task.status, Status::Failed, "{:?}", task.error);
                }
                if tasks.iter().all(|task| task.status == Status::Done) {
                    break tasks;
                }
                tokio::time::sleep(Duration::from_millis(75)).await;
            }
        })
        .await
        .expect("HLS download queue timed out");

        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for ((name, _, split, clip, backend), task) in cases.iter().zip(&tasks) {
            let text = http
                .get(format!("{base}/transfer-stats?run={id}-{name}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            let stats: Value = serde_json::from_str(&text).unwrap();
            let events = &stats["hls-backend"];
            let count = |field: &str| events[field].as_array().map_or(0, Vec::len);
            let other = if *backend == "nativeSegmentTimes" {
                "ffmpegSegmentTimes"
            } else {
                "nativeSegmentTimes"
            };
            assert!(count(backend) > 0, "{name}: {events}");
            assert_eq!(count(other), 0, "{name}: {events}");
            if *split {
                assert!(
                    count("videoSegmentTimes") > 0 && count("audioSegmentTimes") > 0,
                    "{name}: {events}"
                );
            }

            assert!(
                !staging_dir(task).exists(),
                "{name}: staging was left behind"
            );
            let output = queue.output_path(&task.id).unwrap();
            assert_eq!(
                output.extension().and_then(|extension| extension.to_str()),
                Some("mp4")
            );
            let probe = Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=format_name,duration:stream=codec_name,codec_type",
                    "-of",
                    "json",
                ])
                .arg(&output)
                .output()
                .unwrap();
            assert!(
                probe.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&probe.stderr)
            );
            let media: Value = serde_json::from_slice(&probe.stdout).unwrap();
            let container = media["format"]["format_name"].as_str().unwrap();
            assert!(
                container.split(',').any(|value| value == "mp4"),
                "{name}: {container}"
            );
            let duration = media["format"]["duration"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            let expected_seconds = if *clip { 2.0 } else { 12.0 };
            assert!(
                (duration - expected_seconds).abs() < 0.2,
                "{name}: {duration}"
            );
            let streams = media["streams"].as_array().unwrap();
            assert!(streams
                .iter()
                .any(|stream| stream["codec_type"] == "video" && stream["codec_name"] == "h264"));
            assert!(streams
                .iter()
                .any(|stream| stream["codec_type"] == "audio" && stream["codec_name"] == "aac"));
            let decode = Command::new(&ffmpeg)
                .args(["-nostdin", "-v", "error", "-xerror", "-i"])
                .arg(&output)
                .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                decode.status.success(),
                "{name}: {}",
                String::from_utf8_lossy(&decode.stderr)
            );
        }
    });
}
