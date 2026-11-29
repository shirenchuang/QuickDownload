use super::{published_dir, Tools};
use crate::{
    connection::Connection,
    model::{
        audio_preference::{AudioPreference, Fallback},
        DownloadOptions, MediaItem, Mode, Settings, Status,
    },
    queue::Queue,
    smoke::options,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn real_audio_preferences_select_language_and_respect_fallback_and_manual_format() {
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
                    format!("{base}/muxed-languages.mpd"),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        let [hls, muxed] = inspected.items.as_slice() else {
            panic!("{:?}", inspected.warnings)
        };
        let detached_french = [("1200", None), ("audio-French", Some("fr"))];
        let detached_english = [("1200", None), ("audio-English", Some("en"))];

        let preferred = recipe(&["de-DE", "fre", "eng"], Fallback::Required);
        let regional = recipe(&["fr-CA"], Fallback::Required);
        let auto = recipe(&["ja-JP"], Fallback::Automatic);
        let missing = recipe(&["ja-JP"], Fallback::Required);
        let mut manual = missing.clone();
        manual.advanced.format_selector = Some("1200+audio-English".into());
        let mut audio_only = recipe(&["fra"], Fallback::Required);
        audio_only.mode = Mode::Audio;

        let batch = preview(&tools, &settings.connection, &[hls, muxed], &preferred).await;
        assert_eq!(batch.len(), 2);
        assert_selection(&batch[0], &detached_french);
        assert_selection(&batch[1], &[("muxed-fr", Some("fr-CA"))]);
        let region_plan = preview(&tools, &settings.connection, &[muxed, hls], &regional).await;
        assert_selection(&region_plan[0], &[("muxed-fr", Some("fr-CA"))]);
        assert_unavailable(&region_plan[1]);

        let mut default = options(Mode::Video);
        default.advanced.embed_metadata = true;
        let normal = preview(&tools, &settings.connection, &[hls], &default).await;
        let fallback = preview(&tools, &settings.connection, &[hls], &auto).await;
        assert_selection(&fallback[0], &detached_english);
        assert_eq!(fallback[0]["tracks"], normal[0]["tracks"]);
        assert_eq!(fallback[0]["files"], normal[0]["files"]);
        let missing_row = preview(&tools, &settings.connection, &[hls], &missing).await;
        assert_unavailable(&missing_row[0]);
        let overridden = preview(&tools, &settings.connection, &[hls], &manual).await;
        assert_selection(&overridden[0], &detached_english);
        let audio_row = preview(&tools, &settings.connection, &[hls], &audio_only).await;
        assert_selection(&audio_row[0], &[("audio-French", Some("fr"))]);
        let mut many_sections = recipe(
            &[
                "fr",
                "en-abcdef01-abcdef02-abcdef03",
                "es-abcdef01-abcdef02-abcdef03",
                "pt-abcdef01-abcdef02-abcdef03",
                "de-abcdef01-abcdef02-abcdef03",
                "ko-abcdef01-abcdef02-abcdef03",
            ],
            Fallback::Required,
        );
        many_sections.hls_sections = (0..24).collect();
        let connection = settings.connection.prepare(None).unwrap();
        let (mut command, _cache) = tools.command(&connection).await.unwrap();
        let format_resources =
            super::download_media_arguments(&mut command, &many_sections, false).unwrap();
        assert_eq!(
            format_resources.len(),
            1,
            "long selector needs a configuration file"
        );
        let selected = command
            .args(["--simulate", "--print", "%(format_id)s", "--", &hls.url])
            .output()
            .await
            .unwrap();
        assert!(
            selected.status.success(),
            "{}",
            String::from_utf8_lossy(&selected.stderr)
        );
        // This fixture only has index 0. It confirms the full selector and its quoted
        // language filters were read successfully despite the other absent section indexes.
        assert!(String::from_utf8_lossy(&selected.stdout).contains("audio-French"));

        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![hls.clone(), muxed.clone()], preferred)
                .unwrap()
                .added,
            2
        );
        let equivalent = recipe(&["de-de", "fr", "en"], Fallback::Required);
        assert_eq!(
            queue.enqueue(vec![hls.clone()], equivalent).unwrap().added,
            0
        );
        for options in [auto, missing, manual] {
            assert_eq!(queue.enqueue(vec![hls.clone()], options).unwrap().added, 1);
        }
        assert_eq!(
            queue
                .enqueue(vec![muxed.clone(), hls.clone()], regional)
                .unwrap()
                .added,
            2
        );
        assert_eq!(
            queue.enqueue(vec![hls.clone()], audio_only).unwrap().added,
            1
        );
        queue.set_paused(false).unwrap();
        let tasks = tokio::time::timeout(Duration::from_secs(40), async {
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
        .expect("language-preference queue did not settle");
        assert_eq!(tasks.len(), 8);
        for (index, frequency) in [(0, 880.0), (1, 880.0), (2, 440.0), (4, 440.0), (5, 880.0)] {
            let task = &tasks[index];
            assert_eq!(
                task.status,
                Status::Done,
                "{}: {:?}",
                task.item.title,
                task.error
            );
            assert_output(
                &queue.output_path(&task.id).unwrap(),
                frequency,
                ffmpeg,
                ffprobe,
            );
        }
        for refused in [&tasks[3], &tasks[6]] {
            assert_eq!(refused.status, Status::Failed);
            assert!(
                refused
                    .error
                    .as_deref()
                    .is_some_and(|error| error.contains("音轨")),
                "{:?}",
                refused.error
            );
            assert!(queue.output_path(&refused.id).is_err());
            assert!(!published_dir(refused).exists());
        }
        let audio = &tasks[7];
        assert_eq!(audio.status, Status::Done, "{:?}", audio.error);
        let path = queue.output_path(&audio.id).unwrap();
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("mp3"));
        let streams = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&path)
            .output()
            .unwrap();
        assert!(streams.status.success());
        assert_eq!(String::from_utf8_lossy(&streams.stdout).trim(), "audio");
        assert_decoded_frequency(&path, 880.0, ffmpeg);
    });
}

fn recipe(languages: &[&str], fallback: Fallback) -> DownloadOptions {
    let mut recipe = options(Mode::Video);
    recipe.audio_preference = AudioPreference {
        languages: languages
            .iter()
            .map(|language| (*language).to_owned())
            .collect(),
        fallback,
        channels: None,
    };
    recipe.advanced.embed_metadata = true;
    recipe
}

async fn preview(
    tools: &Tools,
    connection: &Connection,
    items: &[&MediaItem],
    recipe: &DownloadOptions,
) -> Vec<Value> {
    let plan = tools
        .simulate_download_plan(
            items.iter().map(|item| (*item).clone()).collect(),
            recipe.clone(),
            connection.clone(),
            None,
        )
        .await
        .unwrap();
    let mut serialized = serde_json::to_value(plan).unwrap();
    std::mem::take(serialized["rows"].as_array_mut().unwrap())
}

fn assert_selection(row: &Value, expected: &[(&str, Option<&str>)]) {
    let tracks = row["tracks"].as_array().unwrap();
    let actual = tracks
        .iter()
        .map(|track| (track["id"].as_str().unwrap(), track["language"].as_str()))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected, "{row}");
    assert_eq!(row["files"].as_array().unwrap().len(), 1, "{row}");
}

fn assert_unavailable(row: &Value) {
    assert!(row["files"].as_array().unwrap().is_empty());
    assert!(
        row["warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("音轨")),
        "{row}"
    );
}

fn assert_output(path: &Path, expected: f64, ffmpeg: &Path, ffprobe: &Path) {
    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name",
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
    let probed: Value = serde_json::from_slice(&probe.stdout).unwrap();
    let duration = probed["format"]["duration"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!((duration - 12.0).abs() < 0.15, "{path:?}: {duration}s");
    let streams = probed["streams"].as_array().unwrap();
    assert_eq!(streams.len(), 2);
    assert_eq!(streams[0]["codec_type"], "video");
    assert_eq!(streams[0]["codec_name"], "h264");
    assert_eq!(streams[1]["codec_type"], "audio");
    assert_eq!(streams[1]["codec_name"], "aac");
    assert_decoded_frequency(path, expected, ffmpeg);
}

fn assert_decoded_frequency(path: &Path, expected: f64, ffmpeg: &Path) {
    let decoded = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args([
            "-ss", "2", "-map", "0:a:0", "-t", "0.4", "-ac", "1", "-ar", "8000", "-f", "s16le", "-",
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
    // A container timestamp can round by one sample when resampling the excerpt.
    assert!(
        samples.len().abs_diff(3200) <= 1,
        "{path:?}: {} samples",
        samples.len()
    );
    let crossings = samples
        .windows(2)
        .filter(|pair| pair[0] <= 0 && pair[1] > 0)
        .count();
    let actual = crossings as f64 * 8_000.0 / samples.len() as f64;
    assert!(
        (actual - expected).abs() < 6.0,
        "{path:?}: {actual} Hz, expected {expected} Hz"
    );
}
