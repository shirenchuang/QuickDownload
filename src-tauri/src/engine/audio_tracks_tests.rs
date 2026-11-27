use super::Tools;
use crate::{
    connection::Connection,
    model::{Mode, Settings, Status},
    queue::Queue,
    smoke::options,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn real_hls_audio_selection_preserves_tracks_order_and_pack_exports() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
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
        let inspected = tools
            .analyze(
                vec![
                    format!("{base}/master-multi-audio.m3u8"),
                    format!("{base}/master.m3u8"),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        let [multi, legacy] = inspected.items.as_slice() else {
            panic!("{:?}", inspected.warnings)
        };

        let english =
            json!({"id":"audio-English", "kind":"audio", "language":"en", "note":"English"});
        let french = json!({"id":"audio-French", "kind":"audio", "language":"fr", "note":"French"});
        let video = json!({"id":"1200", "kind":"video"});
        for expected in [&english, &french] {
            let format = multi
                .formats
                .iter()
                .find(|format| Some(format.id.as_str()) == expected["id"].as_str())
                .unwrap();
            assert_eq!(format.language.as_deref(), expected["language"].as_str());
            assert_eq!(format.format_note.as_deref(), expected["note"].as_str());
            assert_eq!(format.video_codec.as_deref(), Some("none"));
        }

        let mut reverse = options(Mode::Video);
        reverse.advanced.format_selector = Some("1200+audio-French+audio-English".into());
        reverse.advanced.audio_multistreams = true;
        reverse.advanced.embed_metadata = true;
        let mut pack = options(Mode::Pack);
        pack.container = "mkv".into();
        pack.audio_format = "wav".into();
        pack.pack_audio = true;
        pack.pack_subtitles = false;
        pack.pack_cover = false;
        pack.pack_description = false;
        let mut automatic_audio = options(Mode::Video);
        automatic_audio.advanced.format_selector = Some("1200+ba".into());
        let mut silent_video = options(Mode::Video);
        silent_video.advanced.format_selector = Some("1200".into());
        pack.advanced.format_selector = Some("1200+audio-English+audio-French".into());
        pack.advanced.audio_multistreams = true;
        pack.advanced.embed_metadata = true;

        for (recipe, tracks, ids) in [
            (
                &reverse,
                json!([video, french, english]),
                json!(["1200", "audio-French", "audio-English"]),
            ),
            (
                &pack,
                json!([video, english, french]),
                json!(["1200", "audio-English", "audio-French"]),
            ),
        ] {
            let preview = tools
                .simulate_download_plan(
                    vec![multi.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let serialized = serde_json::to_value(preview).unwrap();
            let row = &serialized["rows"][0];
            assert_eq!(row["formatIds"], ids, "{row}");
            let actual = row["tracks"].as_array().unwrap();
            let expected = tracks.as_array().unwrap();
            assert_eq!(actual.len(), expected.len(), "{row}");
            for (found, expected) in actual.iter().zip(expected) {
                for (key, value) in expected.as_object().unwrap() {
                    assert_eq!(&found[key], value, "{row}");
                }
            }
            assert_eq!(actual[0]["videoCodec"], "avc1.64001f");
            let files = row["files"].as_array().unwrap();
            assert_eq!(files.len(), 1);
            assert!(files[0]["name"]
                .as_str()
                .unwrap()
                .ends_with(&format!(".{}", recipe.container)));
        }

        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        for (item, recipe) in [
            (multi, reverse),
            (multi, pack),
            (legacy, options(Mode::Video)),
            (multi, automatic_audio),
            (multi, silent_video),
        ] {
            assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = tokio::time::timeout(Duration::from_secs(35), async {
            loop {
                let tasks = queue.snapshot().tasks;
                if tasks.iter().all(|task| {
                    matches!(
                        task.status,
                        Status::Done
                            | Status::Archived
                            | Status::Failed
                            | Status::Limited
                            | Status::Filtered
                    )
                }) {
                    return tasks;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("multi-audio queue did not settle");
        assert_eq!(tasks.len(), 5);
        for task in &tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
        }

        let output = queue.output_path(&tasks[0].id).unwrap();
        assert_tracks(
            &output,
            &[(880.0, Some("fra")), (440.0, Some("eng"))],
            ffmpeg,
            ffprobe,
        );
        let summary = serde_json::to_value(
            crate::history_merge::inspect_output(&output, ffprobe)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!((summary["duration"].as_f64().unwrap() - 12.0).abs() < 0.15);
        let tracks = summary["tracks"].as_array().unwrap();
        assert_eq!(tracks.len(), 3);
        assert_eq!(tracks[0]["kind"], "video");
        assert_eq!(tracks[0]["codec"], "h264");
        assert_eq!(tracks[0]["height"], 360);
        assert_eq!(tracks[1]["kind"], "audio");
        assert_eq!(tracks[1]["language"], "fra");
        assert_eq!(tracks[1]["default"], true);
        assert_eq!(tracks[2]["language"], "eng");
        let folder = queue.output_path(&tasks[1].id).unwrap();
        assert_eq!(tasks[1].media_files.len(), 1);
        let video = folder.join(&tasks[1].media_files[0]);
        assert_tracks(
            &video,
            &[(440.0, Some("eng")), (880.0, Some("fra"))],
            ffmpeg,
            ffprobe,
        );
        assert_eq!(tasks[1].audio_files.len(), 2);
        for (index, (name, frequency)) in
            tasks[1].audio_files.iter().zip([440.0, 880.0]).enumerate()
        {
            assert!(
                name.ends_with(&format!("-音轨{:03}.wav", index + 1)),
                "{name}"
            );
            assert_frequency(&folder.join(name), 0, frequency, ffmpeg);
        }
        let output = queue.output_path(&tasks[2].id).unwrap();
        assert_tracks(&output, &[(440.0, None)], ffmpeg, ffprobe);
        let output = queue.output_path(&tasks[3].id).unwrap();
        assert_tracks(&output, &[(440.0, None)], ffmpeg, ffprobe);
        let output = queue.output_path(&tasks[4].id).unwrap();
        assert_tracks(&output, &[], ffmpeg, ffprobe);
        let summary = serde_json::to_value(
            crate::history_merge::inspect_output(&output, ffprobe)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(summary["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(summary["tracks"][0]["kind"], "video");
    });
}

fn assert_tracks(path: &Path, expected: &[(f64, Option<&str>)], ffmpeg: &Path, ffprobe: &Path) {
    let result = Command::new(ffprobe)
        .args(["-v", "error", "-show_entries", "format=duration:stream=index,codec_type,codec_name:stream_tags=language:stream_disposition=default", "-of", "json"])
        .arg(path).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let probed: Value = serde_json::from_slice(&result.stdout).unwrap();
    let duration = probed["format"]["duration"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!((duration - 12.0).abs() < 0.15, "{path:?}: {duration}s");
    let streams = probed["streams"].as_array().unwrap();
    assert_eq!(streams.len(), expected.len() + 1);
    assert_eq!(streams[0]["codec_type"], "video");
    assert_eq!(streams[0]["codec_name"], "h264");
    for (index, (stream, &(frequency, language))) in streams[1..].iter().zip(expected).enumerate() {
        assert_eq!(stream["codec_type"], "audio");
        assert_eq!(stream["codec_name"], "aac");
        assert_eq!(stream["disposition"]["default"], u8::from(index == 0));
        if let Some(language) = language {
            assert_eq!(stream["tags"]["language"], language);
        }
        assert_frequency(path, index, frequency, ffmpeg);
    }
}

fn assert_frequency(path: &Path, track: usize, expected: f64, ffmpeg: &Path) {
    let selector = format!("0:a:{track}");
    let decoded = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-ss", "2", "-i"])
        .arg(path)
        .args([
            "-map", &selector, "-t", "0.4", "-ac", "1", "-ar", "8000", "-f", "s16le", "-",
        ])
        .output()
        .unwrap();
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    let samples: Vec<_> = decoded
        .stdout
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(samples.len(), 3200);
    let crossings = samples
        .windows(2)
        .filter(|pair| pair[0] <= 0 && pair[1] > 0)
        .count();
    let actual = crossings as f64 * 8_000.0 / samples.len() as f64;
    assert!(
        (actual - expected).abs() < 6.0,
        "{path:?} track {track}: {actual} Hz, expected {expected} Hz"
    );
}
