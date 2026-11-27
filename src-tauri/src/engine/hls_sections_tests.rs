use super::{published_dir, Tools};
use crate::{
    connection::Connection,
    model::{Mode, Settings, Status, Task},
    queue::Queue,
    smoke::options,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

struct Case {
    label: &'static str,
    playlist: &'static str,
    query: &'static str,
    mode: Mode,
    sections: &'static [u32],
    durations: &'static [f64],
    split_tracks: bool,
    failure: Option<&'static str>,
}

impl Case {
    fn filename_suffix(&self, index: u32) -> String {
        let extension = if self.mode == Mode::Audio {
            "mp3"
        } else {
            "mp4"
        };
        format!(" - HLS {:03}.{extension}", index + 1)
    }
}

const CASES: [Case; 7] = [
    Case {
        label: "one",
        playlist: "hls-discontinuity",
        query: "",
        mode: Mode::Video,
        sections: &[0],
        durations: &[4.0],
        split_tracks: false,
        failure: None,
    },
    Case {
        label: "multiple",
        playlist: "hls-discontinuity",
        query: "",
        mode: Mode::Video,
        sections: &[0, 1],
        durations: &[4.0, 8.0],
        split_tracks: false,
        failure: None,
    },
    Case {
        label: "split",
        playlist: "hls-discontinuity-master",
        query: "",
        mode: Mode::Video,
        sections: &[0, 1],
        durations: &[4.0, 8.0],
        split_tracks: true,
        failure: None,
    },
    Case {
        label: "audio",
        playlist: "hls-discontinuity-master",
        query: "",
        mode: Mode::Audio,
        sections: &[1],
        durations: &[8.0],
        split_tracks: true,
        failure: None,
    },
    Case {
        label: "fallback",
        playlist: "hls-discontinuity",
        query: "&fallback=1",
        mode: Mode::Video,
        sections: &[0],
        durations: &[],
        split_tracks: false,
        failure: Some("无法使用原生下载器精确分段"),
    },
    Case {
        label: "misaligned",
        playlist: "hls-discontinuity-master",
        query: "&shift=1",
        mode: Mode::Video,
        sections: &[0, 1],
        durations: &[],
        split_tracks: true,
        failure: Some("视频和音频时间范围无法对齐"),
    },
    Case {
        label: "empty",
        playlist: "hls-discontinuity",
        query: "&sequence=1",
        mode: Mode::Video,
        sections: &[0],
        durations: &[],
        split_tracks: false,
        failure: Some("所选 HLS 分段不可用"),
    },
];

#[test]
#[ignore = "requires bundled tools and a running tests/transfer_fixture.py server"]
fn real_hls_sections_select_distinct_outputs_and_leave_whole_media_unarchived() {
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
        let batch = uuid::Uuid::new_v4();
        let inputs = CASES
            .iter()
            .map(|case| {
                format!(
                    "{base}/{}.m3u8?run={batch}-{}{}",
                    case.playlist, case.label, case.query
                )
            })
            .collect();
        let analysis = tools.analyze(inputs, &settings.connection).await.unwrap();
        assert_eq!(analysis.items.len(), CASES.len(), "{:?}", analysis.warnings);
        for (case, item) in CASES
            .iter()
            .zip(&analysis.items)
            .filter(|(case, _)| case.failure.is_none())
        {
            let sections = serde_json::to_value(
                tools
                    .hls_sections(item.clone(), &settings.connection)
                    .await
                    .unwrap(),
            )
            .unwrap();
            let heights = if case.split_tracks {
                vec![360]
            } else {
                Vec::new()
            };
            assert_eq!(
                sections,
                json!([{"index": 0, "heights": heights}, {"index": 1, "heights": heights}])
            );
            let mut recipe = options(case.mode);
            recipe.hls_sections = case.sections.to_vec();
            if case.mode == Mode::Audio {
                recipe.audio_loudness = Some(crate::audio_loudness::Target::Broadcast);
            }
            let preview = serde_json::to_value(
                tools
                    .simulate_download_plan(
                        vec![item.clone()],
                        recipe,
                        settings.connection.clone(),
                        None,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            let row = &preview["rows"][0];
            let files = row["files"].as_array().unwrap();
            assert_eq!(files.len(), case.sections.len(), "{}: {row}", case.label);
            assert!(row["sourceBytes"].is_null(), "{}: {row}", case.label);
            for (file, &index) in files.iter().zip(case.sections) {
                assert!(
                    file["name"]
                        .as_str()
                        .unwrap()
                        .ends_with(&case.filename_suffix(index)),
                    "{}: {file}",
                    case.label
                );
            }
        }
        let whole_item = analysis.items[0].clone();
        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        queue.set_archive_skipping(true).unwrap();
        queue.set_paused(true).unwrap();
        let mut invalid = options(Mode::Video);
        invalid.hls_sections = vec![0];
        invalid.start = Some(1.0);
        invalid.end = Some(2.0);
        assert!(
            invalid.validate().is_err(),
            "sections must not pass through FFmpeg clipping"
        );
        invalid.start = None;
        invalid.end = None;
        invalid.record_live = true;
        assert!(
            invalid.validate().is_err(),
            "sections must not pass through FFmpeg recording"
        );

        for (case, item) in CASES.iter().zip(analysis.items) {
            let mut recipe = options(case.mode);
            recipe.hls_sections = case.sections.to_vec();
            if case.mode == Mode::Audio {
                recipe.audio_loudness = Some(crate::audio_loudness::Target::Broadcast);
            }
            assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for (case, task) in CASES.iter().zip(&tasks) {
            if let Some(failure) = case.failure {
                assert_eq!(
                    task.status,
                    Status::Failed,
                    "{} produced {:?}",
                    case.label,
                    task.output_path
                );
                assert!(
                    task.error
                        .as_deref()
                        .is_some_and(|error| error.contains(failure)),
                    "{}: {:?}",
                    case.label,
                    task.error
                );
                assert!(!published_dir(task).exists());
                continue;
            }
            assert_eq!(
                task.status,
                Status::Done,
                "{}: {:?}",
                case.label,
                task.error
            );
            assert_eq!(
                task.media_files.len(),
                case.sections.len(),
                "{}",
                case.label
            );
            let location = queue.output_path(&task.id).unwrap();
            let folder = if location.is_dir() {
                &location
            } else {
                location.parent().unwrap()
            };
            for (&index, &duration) in case.sections.iter().zip(case.durations) {
                let suffix = case.filename_suffix(index);
                let file = task
                    .media_files
                    .iter()
                    .find(|name| name.ends_with(&suffix))
                    .expect(&suffix);
                assert_media(&folder.join(file), case.mode, duration, &ffprobe, &ffmpeg);
            }
            let text = http
                .get(format!("{base}/transfer-stats?run={batch}-{}", case.label))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            let stats: Value = serde_json::from_str(&text).unwrap();
            let requests = stats["hls-discontinuity"]
                .as_object()
                .expect("segment requests");
            let stems: &[_] = if case.mode == Mode::Audio {
                &["discontinuity-audio"]
            } else if case.split_tracks {
                &["discontinuity-video", "discontinuity-audio"]
            } else {
                &["live-stream"]
            };
            let segments = match case.sections {
                [0] => 0..2,
                [1] => 2..6,
                _ => 0..6,
            };
            assert_eq!(
                requests.len(),
                segments.len() * stems.len(),
                "{}: {requests:?}",
                case.label
            );
            for stem in stems {
                for index in segments.clone() {
                    let requested = format!("native:/{stem}{index}.ts");
                    assert!(
                        requests.contains_key(&requested),
                        "{}: missing {requested}",
                        case.label
                    );
                }
            }
        }
        assert!(
            queue.archive_entries().unwrap().is_empty(),
            "section files must not archive the whole item"
        );
        assert_eq!(
            queue
                .enqueue(vec![whole_item], options(Mode::Video))
                .unwrap()
                .added,
            1
        );
        let tasks = wait_for_finished(&queue).await;
        let full = tasks.last().unwrap();
        assert_eq!(full.status, Status::Done, "{:?}", full.error);
        assert_media(
            &queue.output_path(&full.id).unwrap(),
            Mode::Video,
            12.0,
            &ffprobe,
            &ffmpeg,
        );
        assert_eq!(queue.archive_entries().unwrap().len(), 1);
    });
}

async fn wait_for_finished(queue: &Queue) -> Vec<Task> {
    tokio::time::timeout(Duration::from_secs(45), async {
        loop {
            let tasks = queue.snapshot().tasks;
            if tasks.iter().all(|task| {
                matches!(
                    task.status,
                    Status::Done
                        | Status::Failed
                        | Status::Archived
                        | Status::Limited
                        | Status::Filtered
                )
            }) {
                break tasks;
            }
            tokio::time::sleep(Duration::from_millis(75)).await;
        }
    })
    .await
    .expect("HLS section queue timed out")
}

fn assert_media(path: &Path, mode: Mode, expected: f64, ffprobe: &Path, ffmpeg: &Path) {
    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=format_name,duration:stream=codec_name,codec_type",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let media: Value = serde_json::from_slice(&probe.stdout).unwrap();
    let container = if mode == Mode::Audio { "mp3" } else { "mp4" };
    assert!(media["format"]["format_name"]
        .as_str()
        .unwrap()
        .split(',')
        .any(|value| value == container));
    let duration = media["format"]["duration"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!(
        (duration - expected).abs() < 0.2,
        "{path:?}: {duration}, expected {expected}"
    );
    let streams = media["streams"].as_array().unwrap();
    if mode == Mode::Video {
        assert!(streams
            .iter()
            .any(|stream| stream["codec_type"] == "video" && stream["codec_name"] == "h264"));
    } else {
        assert!(streams.iter().all(|stream| stream["codec_type"] == "audio"));
    }
    let codec = if mode == Mode::Audio { "mp3" } else { "aac" };
    assert!(streams
        .iter()
        .any(|stream| stream["codec_type"] == "audio" && stream["codec_name"] == codec));
    let decode = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-xerror", "-i"])
        .arg(path)
        .args(["-map", "0:v:0?", "-map", "0:a:0", "-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        decode.status.success(),
        "{}",
        String::from_utf8_lossy(&decode.stderr)
    );
}
