use super::{compile, FilenameReplacement};
use crate::{
    advanced::FilenameStyle,
    engine::Tools,
    model::{DownloadOptions, MediaItem, Mode, Settings, Status},
    queue::Queue,
    smoke::options,
};
use std::{path::PathBuf, time::Duration};

fn custom(mode: Mode, template: &str) -> DownloadOptions {
    let mut options = options(mode);
    options.advanced.filename_style = Some(FilenameStyle::Custom);
    options.advanced.filename_template = Some(template.into());
    options
}

#[test]
fn accepted_tokens_and_literal_escapes_compile_to_fallbacks() {
    assert_eq!(
        compile(Some(" 100% {{版本}} {title} {index}.{ext} ")).unwrap(),
        "100%% {版本} %(title,id|素材)s %(playlist_index,__qd_source_index|单条)05d"
    );
    for invalid in [
        "/",
        "../{title}",
        r"C:\out\{title}",
        r"\share\{title}",
        "thumbnail:{title}",
        "{title}/out",
        "bad\ninput",
        "{unknown}",
        "{title",
        "bare}",
        "..",
        ".{ext}",
        "",
    ] {
        assert!(compile(Some(invalid)).is_err(), "{invalid}");
    }
}

#[test]
fn queue_duplicate_keys_follow_rendered_recipe_and_source_index() {
    let directory = tempfile::tempdir().unwrap();
    let settings = Settings {
        destination: directory.path().join("downloads").to_string_lossy().into(),
        concurrency: 1,
        ..fixture_settings()
    };
    let queue = Queue::open(
        &directory.path().join("queue.sqlite3"),
        settings,
        Tools::discover(directory.path(), directory.path().join("cache")),
    )
    .unwrap();
    queue.set_paused(true).unwrap();
    let mut item: MediaItem = serde_json::from_value(serde_json::json!({
        "url": "https://example.test/video", "title": "Video", "source": "Test",
        "heights": [360], "subtitles": [], "isFlat": false, "sourceIndex": 12,
    }))
    .unwrap();
    let add = |template: &str, item: &MediaItem| {
        queue
            .enqueue(vec![item.clone()], custom(Mode::Video, template))
            .unwrap()
            .added
    };
    assert_eq!(add("{title}", &item), 1);
    assert_eq!(add(" {title}.{ext} ", &item), 0);
    assert_eq!(add("Version - {title}", &item), 1);
    assert_eq!(add("{index} - {title}", &item), 1);
    item.source_index = Some(13);
    assert_eq!(add("{index} - {title}", &item), 1);
    assert_eq!(add("{title}", &item), 0);
}

fn fixture_settings() -> Settings {
    Settings {
        destination: String::new(),
        concurrency: 1,
        folder_by: Default::default(),
        connection: Default::default(),
        transcription: Default::default(),
    }
}

#[test]
#[ignore = "requires bundled yt-dlp and FFmpeg with tests/media_fixture.py"]
fn filename_cleanup_matches_published_files_and_preserves_media_title() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let url = format!("{base}/page.html");
        let connection = crate::connection::Connection {
            direct: true,
            ..Default::default()
        };
        let item = tools
            .analyze(vec![url], &connection)
            .await
            .unwrap()
            .items
            .pop()
            .unwrap();
        let title_suffix = item
            .title
            .strip_prefix("QuickDownload local ")
            .expect("fixture title");
        let destination = directory.path().join("downloads");
        let settings = Settings {
            destination: destination.to_string_lossy().into_owned(),
            connection: connection.clone(),
            ..fixture_settings()
        };
        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        let mut media = options(Mode::Video);
        media.advanced.embed_metadata = true;
        let subtitles = custom(Mode::Subs, "{{课程}} {title} [完]");
        let rules = |value| serde_json::from_value::<Vec<FilenameReplacement>>(value).unwrap();
        for (mut recipe, edits, key, filename) in [
            (
                media,
                rules(serde_json::json!([
                    {"find":"QuickDownload ","replacement":"","position":"prefix"},
                    {"find":title_suffix,"replacement":"(课程.*)/初版","position":"suffix"},
                    {"find":"(课程.*)","replacement":r"$1\g<title>"}
                ])),
                "files",
                "local $1_g_title__初版.mp4",
            ),
            (
                subtitles,
                rules(serde_json::json!([
                    {"find":"{课程} ","replacement":"","position":"prefix"},
                    {"find":" [完]","replacement":"","position":"suffix"},
                    {"find":item.title,"replacement":"第 01 集"}
                ])),
                "sidecars",
                "第 01 集.en.srt",
            ),
            (
                options(Mode::Audio),
                rules(serde_json::json!([{"find":item.title,"replacement":""}])),
                "files",
                "素材.mp3",
            ),
        ] {
            recipe.advanced.filename_replacements = edits;
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            assert_eq!(plan["rows"][0][key][0]["name"], filename, "{plan}");
            let mode = recipe.mode;
            assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
            let task = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let task = queue
                        .snapshot()
                        .tasks
                        .into_iter()
                        .find(|task| task.options.mode == mode)
                        .unwrap();
                    if matches!(task.status, Status::Done | Status::Failed) {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            assert_eq!(task.item.title, item.title);
            let path = queue.output_path(&task.id).unwrap();
            assert!(path.starts_with(&destination) && path.is_file(), "{path:?}");
            assert_eq!(path.file_name().unwrap(), filename);
            if mode == Mode::Video {
                let probe = std::process::Command::new(tools.ffmpeg_tools().unwrap().1)
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "format_tags=title",
                        "-of",
                        "json",
                    ])
                    .arg(&path)
                    .output()
                    .unwrap();
                assert!(probe.status.success());
                let tags: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
                assert_eq!(tags["format"]["tags"]["title"], item.title);
            }
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py server"]
fn actual_custom_filenames_use_fallbacks_and_safe_paths() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let mut results = tools
            .analyze(vec![format!("{base}/page.html")], &Default::default())
            .await
            .unwrap();
        assert_eq!(results.items.len(), 1, "{:?}", results.warnings);
        let mut item = results.items.pop().unwrap();
        item.source_index = Some(12);
        let destination = directory.path().join("downloads");
        let settings = Settings {
            destination: destination.to_string_lossy().into(),
            ..fixture_settings()
        };
        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        let cases = [
            (
                Mode::Video,
                "CON.{title} - {index} - {author} - 100%.{ext}",
                format!("_CON.{} - 00012 - 未知作者 - 100%.mp4", item.title),
            ),
            (
                Mode::Subs,
                "{title} - {index}",
                format!("{} - 00012.en.srt", item.title),
            ),
        ];
        for (mode, template, filename) in cases {
            assert_eq!(
                queue
                    .enqueue(vec![item.clone()], custom(mode, template))
                    .unwrap()
                    .added,
                1
            );
            let task = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let task = queue
                        .snapshot()
                        .tasks
                        .into_iter()
                        .find(|task| task.options.mode == mode)
                        .unwrap();
                    if matches!(task.status, Status::Done | Status::Failed) {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let output = queue.output_path(&task.id).unwrap();
            assert!(
                output.starts_with(&destination) && output.is_file(),
                "{output:?}"
            );
            assert_eq!(output.file_name().unwrap().to_string_lossy(), filename);
        }
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and FFmpeg with tests/media_fixture.py"]
fn collection_naming_and_short_ascii_clips_match_the_download_plan() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let mut sources = tools
            .analyze(vec![format!("{base}/page.html")], &Default::default())
            .await
            .unwrap();
        let mut item = sources.items.pop().expect("local media item");
        item.source = "Library".into();
        item.source_index = Some(12);
        item.playlist_title = Some("Workshop: 100% %(title)s".into());
        let settings = Settings {
            destination: directory
                .path()
                .join("downloads")
                .to_string_lossy()
                .into_owned(),
            ..fixture_settings()
        };
        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        let mut indexed = options(Mode::Video);
        indexed.advanced.filename_style = Some(FilenameStyle::IndexTitle);
        indexed.advanced.filename_stem_limit = Some(32);
        let described = custom(Mode::Video, "{site} - {playlist} - {index}");
        let mut clipped = custom(Mode::Pack, "课程 {{版本}} {site} - {title}");
        clipped.advanced.filename_stem_limit = Some(32);
        clipped.advanced.ascii_filenames = true;
        clipped.clips = vec![
            crate::clips::ClipRange {
                start: 0.25,
                end: 0.80,
            },
            crate::clips::ClipRange {
                start: 1.10,
                end: 1.80,
            },
        ];
        clipped.pack_audio = true;
        clipped.pack_cover = false;
        clipped.pack_description = false;
        clipped.subtitle_language = Some("en".into());
        for (case, options) in [
            ("index", indexed),
            ("literal", described),
            ("clips", clipped),
        ] {
            item.url = format!("{base}/page.html?naming={case}");
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    options.clone(),
                    Default::default(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let planned = plan["rows"][0]["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| entry["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            match case {
                "index" => assert_eq!(planned, ["00012 - QuickDownload local.mp4"], "{plan}"),
                "literal" => assert_eq!(
                    planned,
                    ["Library - Workshop_ 100% %(title)s - 00012.mp4"],
                    "{plan}"
                ),
                "clips" => {
                    assert_eq!(planned.len(), 2, "{plan}");
                    for (name, suffix) in planned.iter().zip(["-clip001.mp4", "-clip002.mp4"]) {
                        let stem = name.strip_suffix(suffix).expect(name);
                        assert!(
                            stem.is_ascii() && stem.len() <= 32 && stem.contains("Library"),
                            "{name}"
                        );
                    }
                }
                _ => unreachable!(),
            }
            assert_eq!(queue.enqueue(vec![item.clone()], options).unwrap().added, 1);
            let task = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let task = queue
                        .snapshot()
                        .tasks
                        .into_iter()
                        .find(|task| task.item.url == item.url)
                        .unwrap();
                    if matches!(task.status, Status::Done | Status::Failed) {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let path = queue.output_path(&task.id).unwrap();
            if case == "clips" {
                let output_dir = if path.is_dir() {
                    &path
                } else {
                    path.parent().unwrap()
                };
                let mut actual = std::fs::read_dir(output_dir)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                    .filter(|name| !name.starts_with('.'))
                    .collect::<Vec<_>>();
                actual.sort();
                let audio = planned
                    .iter()
                    .map(|file| format!("{}-track001.mp3", file.strip_suffix(".mp4").unwrap()))
                    .collect::<Vec<_>>();
                assert_eq!(task.audio_files, audio);
                let mut expected = planned;
                let sidecars = plan["rows"][0]["sidecars"].as_array().unwrap();
                assert_eq!(sidecars.len(), 2);
                expected.extend(sidecars.iter().map(|entry| entry["name"].as_str().unwrap()));
                expected.extend(audio.iter().map(String::as_str));
                expected.sort_unstable();
                assert_eq!(actual, expected, "{plan}");
            } else {
                assert_eq!(path.file_name().unwrap().to_str(), planned.first().copied());
            }
        }
    });
}
