use crate::{
    engine::Tools,
    model::{DownloadOptions, Mode, Settings, Status, SubtitleChoice, Task},
    queue::Queue,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use uuid::Uuid;

struct FixtureDirectory(PathBuf);

impl Drop for FixtureDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn options(mode: Mode) -> DownloadOptions {
    DownloadOptions {
        mode,
        quality: Some(360),
        ..DownloadOptions::default()
    }
}

async fn wait_for_finished(queue: &Queue) -> Vec<Task> {
    tokio::time::timeout(Duration::from_secs(90), async {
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
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("queue timed out")
}

#[cfg(unix)]
#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn video_password_unlocks_the_original_link_through_preview_and_download() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    tauri::async_runtime::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let actual = Tools::discover(&resources, root.join("actual-cache"));
        let (ffmpeg, ffprobe) = actual.ffmpeg_tools().unwrap();
        let directory = root.join("tools");
        let plugins = root.join("plugins");
        let extractors = plugins.join("fixture/yt_dlp_plugins/extractor");
        fs::create_dir(&directory).unwrap();
        fs::create_dir_all(&extractors).unwrap();
        symlink(ffmpeg, directory.join("ffmpeg")).unwrap();
        symlink(ffprobe, directory.join("ffprobe")).unwrap();
        let secret = "-春\" ' # \\ café";
        fs::write(extractors.join("password_fixture.py"), format!(r#"
from yt_dlp.extractor.common import InfoExtractor
from yt_dlp.utils import ExtractorError

class QuickDownloadPasswordFixtureIE(InfoExtractor):
    _VALID_URL = r'http://127\.0\.0\.1:\d+/(?P<id>password-fixture)(?:\?|$)'

    def _real_extract(self, url):
        received = self.get_param('videopassword')
        if received is None:
            raise ExtractorError('Use the --video-password option', expected=True)
        if received != {secret}:
            raise ExtractorError(f'Wrong video password: {{received}}', expected=True)
        base = url.split('/password-fixture', 1)[0]
        return {{'id':self._match_id(url), 'title':'Locked fixture', 'webpage_url':base+'/canonical-fixture',
                 'formats':[{{'format_id':'local','url':base+'/fixture.mp4','ext':'mp4',
                              'height':360, 'vcodec':'h264', 'acodec':'aac'}}]}}
"#, secret = serde_json::to_string(secret).unwrap())).unwrap();
        let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let wrapper = directory.join("yt-dlp");
        fs::write(
            &wrapper,
            format!(
                r#"#!/bin/bash
args=()
for arg in "$@"; do
    if [[ "$arg" == "--no-plugin-dirs" ]]; then
        args+=("--plugin-dirs" {} "--use-extractors" "QuickDownloadPasswordFixture")
    else
        args+=("$arg")
    fi
done
exec {} "${{args[@]}}"
"#,
                quote(&plugins),
                quote(actual.yt_dlp_path().unwrap())
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(root, root.join("cache"));
        let settings = Settings {
            destination: root.join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let url = format!("{base}/password-fixture");
        let locked = || tools.analyze_links(vec![url.clone()], None, &settings.connection, None);
        let failures = locked().await.unwrap().failures;
        assert!(failures[0].password_required);
        assert_eq!(failures[0].message, crate::video_password::REQUIRED);
        tools
            .video_passwords
            .set(&url, Some("cached-wrong-fixture".into()), false)
            .unwrap();
        let failure = locked().await.unwrap().failures.remove(0);
        assert_eq!(failure.message, crate::video_password::REJECTED);
        assert!(!failure.message.contains("cached-wrong-fixture"));
        tools
            .video_passwords
            .set(&url, Some(secret.into()), false)
            .unwrap();
        let item = locked().await.unwrap().result.items.remove(0);
        assert_eq!(item.title, "Locked fixture");
        assert_eq!(item.url, url);
        let unrelated = tools
            .analyze_links(
                vec![format!("{url}?different=1")],
                None,
                &settings.connection,
                None,
            )
            .await
            .unwrap();
        assert!(unrelated.failures[0].password_required);
        let recipe = options(Mode::Video);
        let plan = tools
            .simulate_download_plan(
                vec![item.clone()],
                recipe.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert!(
            !plan["rows"][0]["files"].as_array().unwrap().is_empty(),
            "{plan}"
        );
        assert!(!plan.to_string().contains(secret));
        let queue = Queue::open(&root.join("queue.sqlite3"), settings, tools.clone()).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished[0].status, Status::Done, "{:?}", finished[0].error);
        let result = fs::read(queue.output_path(&finished[0].id).unwrap()).unwrap();
        assert_eq!(&result[4..8], b"ftyp");
        tools.video_passwords.set(&url, None, false).unwrap();
        assert_eq!(queue.enqueue_again(vec![item], recipe).unwrap().added, 1);
        let failed = wait_for_finished(&queue).await;
        let report = serde_json::to_value(queue.task_diagnostics(&failed[1].id).unwrap()).unwrap();
        assert_eq!(report["passwordRequired"], true);
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn selected_source_cover_is_previewed_and_downloaded_through_the_queue() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    tauri::async_runtime::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let actual = Tools::discover(&resources, root.join("actual-cache"));
        let (ffmpeg, ffprobe) = actual.ffmpeg_tools().unwrap();
        let bundled = root.join("tools");
        fs::create_dir(&bundled).unwrap();
        symlink(ffmpeg, bundled.join("ffmpeg")).unwrap();
        symlink(&ffprobe, bundled.join("ffprobe")).unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let link = format!("{base}/cover-fixture");
        let info = root.join("fixture.info.json");
        fs::write(&info, serde_json::to_vec(&serde_json::json!({
            "id":"cover-fixture","title":"Cover Fixture","extractor":"generic",
            "extractor_key":"Generic","webpage_url":link,"original_url":link,
            "formats":[{"format_id":"fixture","url":format!("{base}/fixture.mp4"),"ext":"mp4","width":640,"height":360,"vcodec":"h264","acodec":"aac"}],
            "thumbnails":[
                {"id":"small","width":320,"height":180,"url":format!("{base}/cover-sm.png")},
                {"id":"large","width":640,"height":360,"url":format!("{base}/cover.jpg")}
            ]
        })).unwrap()).unwrap();
        let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let wrapper = bundled.join("yt-dlp");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec {} --load-info-json {} \"$@\"\n",
                quote(actual.yt_dlp_path().unwrap()),
                quote(&info)
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(root, root.join("cache"));
        let settings = Settings {
            destination: root.join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let item = tools
            .analyze(vec![link], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let large = format!("{base}/cover.jpg");
        let small = format!("{base}/cover-sm.png");
        assert_eq!(item.thumbnail.as_deref(), Some(large.as_str()));
        assert_eq!(item.thumbnail_alternatives, [small.clone()]);

        let list_cover = format!("{base}/list-cover.jpg");
        let list_backup = format!("{base}/list-backup.jpg");
        let mut list_item = item.clone();
        list_item.is_flat = true;
        list_item.thumbnail = Some(list_cover.clone());
        list_item.thumbnail_alternatives = vec![small.clone(), list_backup.clone()];
        let full = tools
            .complete_subscription_metadata(list_item, &settings.connection, None)
            .await
            .unwrap();
        assert_eq!(full.thumbnail.as_deref(), Some(large.as_str()));
        assert_eq!(full.thumbnail_alternatives, [small, list_cover, list_backup]);
        let mut outdated = item.clone();
        outdated.thumbnail = Some(format!("{base}/expired-cover.jpg"));
        outdated.thumbnail_alternatives.clear();
        assert_eq!(
            tools
                .refresh_source_cover_urls(&outdated, &settings.connection)
                .await
                .unwrap(),
            [large, format!("{base}/cover-sm.png")],
        );

        let covers = tools
            .source_covers(&item, &settings.connection)
            .await
            .unwrap();
        assert_eq!(
            covers
                .iter()
                .map(|cover| cover.id.as_str())
                .collect::<Vec<_>>(),
            ["large", "small"]
        );
        assert_eq!((covers[1].width, covers[1].height), (Some(320), Some(180)));
        let mut options = options(Mode::Video);
        options.advanced.thumbnail_selection = Some(crate::advanced::ThumbnailSelection::Best);
        options.advanced.embed_cover = true;
        options.advanced.thumbnail_choice = Some(crate::source_cover::Choice {
            media_key: item.identity(),
            id: "small".into(),
            signature: covers[1].signature.clone(),
        });
        let simulate = |options| {
            tools.simulate_download_plan(
                vec![item.clone()],
                options,
                settings.connection.clone(),
                None,
            )
        };
        let plan = serde_json::to_value(simulate(options.clone()).await.unwrap()).unwrap();
        let sidecars = plan["rows"][0]["sidecars"].as_array().unwrap();
        let cover = sidecars
            .iter()
            .find(|file| file["kind"] == "cover")
            .unwrap();
        let name = cover["name"].as_str().unwrap();
        assert!(name.ends_with(".png"), "{plan}");
        let mut missing = options.clone();
        missing
            .advanced
            .thumbnail_choice
            .as_mut()
            .unwrap()
            .signature = "0".repeat(64);
        let missing_plan = serde_json::to_value(simulate(missing.clone()).await.unwrap()).unwrap();
        assert_eq!(
            missing_plan["rows"][0]["warning"],
            crate::source_cover::UNAVAILABLE
        );
        let database = root.join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let selected_picture = options.advanced.thumbnail_choice.clone();
        assert_eq!(queue.enqueue(vec![item.clone()], options).unwrap().added, 1);
        assert_eq!(queue.enqueue(vec![item.clone()], missing).unwrap().added, 1);
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        assert_eq!(tasks[1].status, Status::Failed, "{:?}", tasks[1].error);
        assert_eq!(tasks[1].error.as_deref(), Some("所选来源封面不可用"));
        let media = crate::output_inventory::playback_file(&tasks[0])
            .unwrap()
            .unwrap();
        let picture = media.with_extension("png");
        let expected = reqwest::get(format!("{base}/cover-sm.png"))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(fs::read(picture).unwrap().as_slice(), expected.as_ref());
        let output = Command::new(ffprobe)
            .args(["-v", "error", "-show_streams", "-of", "json"])
            .arg(&media)
            .output()
            .unwrap();
        assert!(output.status.success());
        let streams: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            streams["streams"]
                .as_array()
                .unwrap()
                .iter()
                .any(|stream| stream["disposition"]["attached_pic"] == 1
                    && stream["width"] == 320
                    && stream["height"] == 180),
            "{streams}"
        );

        let mut metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(&info).unwrap()).unwrap();
        metadata["formats"][0]["url"] = format!("{base}/cover-only-forbidden-media.mp4").into();
        fs::write(&info, serde_json::to_vec(&metadata).unwrap()).unwrap();
        let mut cover_only = crate::smoke::options(Mode::Cover);
        cover_only.advanced.thumbnail_selection = Some(crate::advanced::ThumbnailSelection::Best);
        cover_only.advanced.thumbnail_choice = selected_picture;
        let plan = serde_json::to_value(simulate(cover_only.clone()).await.unwrap()).unwrap();
        let sidecars = plan["rows"][0]["sidecars"].as_array().unwrap();
        assert_eq!(sidecars.len(), 1, "{plan}");
        assert_eq!(sidecars[0]["kind"], "cover", "{plan}");
        assert!(
            sidecars[0]["name"].as_str().unwrap().ends_with(".png"),
            "{plan}"
        );
        assert_eq!(plan["rows"][0]["files"].as_array().unwrap().len(), 0);
        assert_eq!(
            queue.enqueue(vec![item.clone()], cover_only).unwrap().added,
            1
        );
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[2].status, Status::Done, "{:?}", tasks[2].error);
        let selected = queue.output_path(&tasks[2].id).unwrap();
        assert_eq!(fs::read(selected).unwrap().as_slice(), expected.as_ref());

        let mut all = crate::smoke::options(Mode::Cover);
        all.advanced.thumbnail_selection = Some(crate::advanced::ThumbnailSelection::All);
        all.advanced.thumbnail_format = Some(crate::advanced::ThumbnailFormat::Webp);
        let plan = serde_json::to_value(simulate(all.clone()).await.unwrap()).unwrap();
        let sidecars = plan["rows"][0]["sidecars"].as_array().unwrap();
        assert_eq!(sidecars.len(), 2, "{plan}");
        assert!(sidecars.iter().all(
            |file| file["kind"] == "cover" && file["name"].as_str().unwrap().ends_with(".webp")
        ));
        assert_eq!(queue.enqueue(vec![item.clone()], all).unwrap().added, 1);
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[3].status, Status::Done, "{:?}", tasks[3].error);
        let gallery = queue.output_path(&tasks[3].id).unwrap();
        assert!(gallery.is_dir());
        let saved = fs::read_dir(&gallery)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|file| file.path().extension().is_some_and(|ext| ext == "webp"))
            .map(|file| fs::read(file.path()).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(saved.len(), 2);
        assert!(saved.iter().all(|bytes| &bytes[8..12] == b"WEBP"));
        assert_eq!(fs::read_dir(&gallery).unwrap().count(), 2);
        let gallery_task = tasks[3].id.clone();

        let best = crate::smoke::options(Mode::Cover);
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], best.clone())
                .unwrap()
                .added,
            1
        );
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[4].status, Status::Done, "{:?}", tasks[4].error);
        let best_image = queue.output_path(&tasks[4].id).unwrap();
        assert_eq!(best_image.extension().unwrap(), "jpg");

        metadata["thumbnails"] = serde_json::json!([]);
        fs::write(&info, serde_json::to_vec(&metadata).unwrap()).unwrap();
        assert_eq!(queue.enqueue_again(vec![item], best).unwrap().added, 1);
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[5].status, Status::Failed, "{:?}", tasks[5].error);
        assert_eq!(tasks[5].error.as_deref(), Some("来源没有可保存的封面"));
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        let restored = queue.finished_task(&gallery_task).unwrap();
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(&restored).unwrap()).unwrap();
        let files = inventory["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert!(files
            .iter()
            .all(|file| file["kind"] == "cover" && file["primary"] == true));
    });
}

#[test]
#[ignore = "requires local media fixtures and bundled yt-dlp and FFmpeg"]
fn audio_conversion_retains_only_the_source_and_plays_the_audio_result() {
    tauri::async_runtime::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, root.join("cache"));
        let settings = Settings {
            destination: root.join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let queue =
            Queue::open(&root.join("queue.sqlite3"), settings.clone(), tools.clone()).unwrap();
        let cases = [
            ("fixture.mp4", "wav", false, "wav", true),
            ("original.wav", "aiff", false, "aiff", true),
            ("fixture.mp4", "original", false, "m4a", true),
            ("original.wav", "original", false, "wav", false),
            ("fixture.mp4", "wav", true, "wav", true),
            ("fixture.mp4", "best", false, "m4a", true),
        ];
        for (index, (file, format, loudness, _, _)) in cases.iter().enumerate() {
            let source = format!("{base}/{file}?retention={index}");
            let media = tools
                .analyze(vec![source], &settings.connection)
                .await
                .unwrap()
                .items;
            assert_eq!(media.len(), 1);
            let mut recipe = options(Mode::Audio);
            recipe.audio_format = (*format).into();
            recipe.keep_audio_source = true;
            if *loudness {
                recipe.audio_loudness = Some(crate::audio_loudness::Target::Podcast);
            }
            queue.enqueue_again(media, recipe).unwrap();
        }
        let tasks = wait_for_finished(&queue).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for (task, (file, format, loudness, extension, keep)) in tasks.iter().zip(cases) {
            assert_eq!(
                task.status,
                Status::Done,
                "{format}/{loudness}: {:?}",
                task.error
            );
            let info =
                serde_json::to_value(crate::output_inventory::inventory(task).unwrap()).unwrap();
            let files = info["files"].as_array().unwrap();
            assert_eq!(
                files.len(),
                if keep { 2 } else { 1 },
                "{format}/{loudness}: {info}"
            );
            let playback = crate::output_inventory::playback_file(task)
                .unwrap()
                .unwrap();
            assert_eq!(playback.extension().unwrap(), extension);
            if keep {
                let retained = files
                    .iter()
                    .find(|file| file["editingSource"] == true)
                    .unwrap_or_else(|| panic!("{format}/{loudness}: {info}"));
                assert_eq!(retained["primary"], false);
                let name = retained["name"].as_str().unwrap();
                assert!(name.starts_with("转换前/"), "{name}");
                assert!(!name.contains(".qd-audio-src") && !name.contains(".orig."));
                let actual = crate::output_inventory::file(task, name).unwrap();
                let expected = client
                    .get(format!("{base}/{file}"))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap();
                let retained = fs::read(actual).unwrap();
                assert!(
                    retained == expected.as_ref(),
                    "{format}/{loudness}: retained {} bytes, source has {}",
                    retained.len(),
                    expected.len()
                );
            }
        }
    });
}

#[test]
#[ignore = "requires the local HTTP transfer fixture and bundled media tools"]
fn fresh_retry_downloads_every_byte_after_a_corrupted_partial() {
    use crate::connection::Connection;
    use crate::engine::staging_dir;

    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            connection: Connection {
                direct: true,
                ..Default::default()
            },
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let run = Uuid::new_v4();
        let item = tools
            .analyze(
                vec![format!("{base}/transfer-chunked.html?run={run}")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items;
        let recipe = options(Mode::Video);
        let plan = tools
            .simulate_download_plan(item.clone(), recipe.clone(), settings.connection.clone(), None)
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        let name = plan["rows"][0]["files"][0]["name"].as_str().unwrap();
        let database = temp.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings, tools).unwrap();
        queue.set_paused(true).unwrap();
        queue.enqueue(item, recipe).unwrap();
        let task = queue.snapshot().tasks.remove(0);
        let old_stage = staging_dir(&task);
        queue.action(&task.id, "pause").unwrap();
        fs::create_dir_all(&old_stage).unwrap();
        fs::write(old_stage.join(format!("{name}.part")), vec![0; 96 * 1024]).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let stats = || async {
            let raw = client
                .get(format!("{base}/transfer-stats?run={run}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .text()
                .await
                .unwrap();
            serde_json::from_str::<serde_json::Value>(&raw).unwrap()
        };
        let prior_count = stats().await["chunked"]["ranges"].as_array().map_or(0, Vec::len);
        let result = queue
            .apply_selection(
                &[task.id.clone(), "removed".into()],
                crate::queue::SelectionAction::RestartFromStart,
            )
            .unwrap();
        let result = serde_json::to_value(result).unwrap();
        assert_eq!(result, serde_json::json!({"applied": 1, "skipped": 1}));
        queue.set_paused(false).unwrap();
        let completed = wait_for_finished(&queue).await.remove(0);
        assert_eq!(completed.id, task.id);
        assert_eq!(completed.status, Status::Done, "{:?}", completed.error);
        assert!(!old_stage.exists());
        let after = stats().await;
        let restarted = &after["chunked"]["ranges"].as_array().unwrap()[prior_count..];
        assert!(!restarted.is_empty(), "{after}");
        assert!(
            restarted.iter().all(|header| header.is_null()
                || header
                    .as_str()
                    .is_some_and(|range| range.starts_with("bytes=0-"))),
            "{after}"
        );
        let source = client
            .get(format!("{base}/fixture.mp4?run={run}&case=chunked"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(
            fs::read(queue.output_path(&task.id).unwrap()).unwrap(),
            source.as_ref()
        );
    });
}

#[test]
#[ignore = "requires the local transfer fixture, bundled media tools and a real aria2c"]
fn parallel_http_resumes_with_the_original_bytes_after_restart() {
    use crate::connection::Connection;

    tauri::async_runtime::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let binary = std::env::var("QD_ARIA2_TEST_CLI").ok();
        let tools = Tools::discover(&resources, root.join("cache"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").expect("local transfer fixture");
        let settings = Settings {
            destination: root.join("downloads").to_string_lossy().into(),
            concurrency: 1,
            connection: Connection {
                direct: true,
                speed_limit_kib: Some(768),
                ..Default::default()
            },
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let db = root.join("parallel.sqlite3");
        let queue = Queue::open(&db, settings.clone(), tools.clone()).unwrap();
        let source = if let Some(binary) = binary {
            crate::http_accelerator::set_local(root, Some(binary))
                .await
                .unwrap();
            "custom"
        } else {
            "bundled"
        };
        let status = serde_json::to_value(tools.status()).unwrap();
        assert_eq!(status["aria2Source"], source);
        assert_eq!(status["aria2Available"], true);
        let run = Uuid::new_v4();
        let source = format!("{base}/transfer-parallel.html?run={run}");
        let item = tools
            .analyze(vec![source], &settings.connection)
            .await
            .unwrap()
            .items;
        let mut recipe = options(Mode::Video);
        recipe.transfer.http_connections = Some(4);
        assert_eq!(queue.enqueue(item, recipe).unwrap().added, 1);
        let task = queue.snapshot().tasks[0].clone();
        let work = crate::engine::staging_dir(&task).join(".quickdownload-parallel-http");
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let current = &queue.snapshot().tasks[0];
                assert_ne!(current.status, Status::Failed, "{:?}", current.error);
                if current
                    .progress
                    .is_some_and(|value| (20.0..95.0).contains(&value))
                    && current.speed.is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("aria2 should report live progress");
        queue.action(&task.id, "pause").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while queue.has_workers() {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(queue.snapshot().tasks[0].status, Status::Paused);
        assert!(fs::read_dir(&work).unwrap().flatten().any(|entry| entry
            .path()
            .extension()
            .is_some_and(|extension| extension == "aria2")));

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let stats_url = format!("{base}/transfer-stats?run={run}");
        let stats = || async {
            let response = client.get(&stats_url).send().await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&response.bytes().await.unwrap()).unwrap()
        };
        let before = stats().await;
        let before = before["parallel"]["ranges"].as_array().unwrap();
        assert!(
            before
                .iter()
                .filter(|range| range.as_str().is_some_and(|range| range
                    .strip_prefix("bytes=")
                    .is_some_and(|bounds| !bounds.starts_with("0-"))))
                .count()
                >= 2
        );
        drop(queue);

        let reopened = Queue::open(&db, settings, tools).unwrap();
        assert_eq!(
            reopened.snapshot().tasks[0]
                .options
                .transfer
                .http_connections,
            Some(4)
        );
        reopened.action(&task.id, "resume").unwrap();
        let finished = wait_for_finished(&reopened).await.pop().unwrap();
        assert_eq!(finished.status, Status::Done, "{:?}", finished.error);
        assert!(!work.exists());
        let final_path = reopened.output_path(&task.id).unwrap();
        let original = client
            .get(format!(
                "{base}/rate-fixture.mp4?case=parallel&run=expected-{run}"
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert!(fs::read(&final_path).unwrap() == original);
        let after = stats().await;
        assert!(
            after["parallel"]["ranges"].as_array().unwrap()[before.len()..]
                .iter()
                .any(|range| range
                    .as_str()
                    .is_some_and(|range| !before.iter().any(|previous| previous == range)))
        );
        let throttled = Tools::discover(&resources, root.join("cache"))
            .analyze(
                vec![format!("{base}/transfer-site-limit-always.html?run={run}")],
                &reopened.settings().connection,
            )
            .await
            .unwrap()
            .items;
        let mut recipe = options(Mode::Video);
        recipe.transfer.http_connections = Some(4);
        recipe.transfer.retries = Some(0);
        assert_eq!(reopened.enqueue(throttled, recipe).unwrap().added, 1);
        let blocked = wait_for_finished(&reopened).await.pop().unwrap();
        assert_eq!(blocked.status, Status::Failed, "{:?}", blocked.error);
        assert!(
            crate::site_limits::deadline(&reopened.snapshot().site_limits, &blocked).is_some(),
            "{:?}",
            blocked.error
        );
        assert!(blocked.error.unwrap().contains("429"));
        crate::http_accelerator::set_local(root, None)
            .await
            .unwrap();
        assert!(crate::http_accelerator::local_selection(root).is_none());
    })
}

#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn video_conversion_preserves_its_input_and_can_keep_independent_tracks() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let ffprobe = tools.ffmpeg_tools().unwrap().1;
        let settings = Settings {
            destination: root.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        let cases = [
            ("fixture.mp4", "mkv", true, false),
            ("fixture.mp4", "webm", true, false),
            ("fixture.mp4", "mp4", false, false),
            ("source-dash.mpd", "webm", true, true),
        ];
        for (index, (file, container, _, tracks)) in cases.iter().enumerate() {
            let mut choices = options(Mode::Video);
            choices.container = (*container).into();
            choices.keep_editing_source = true;
            choices.keep_source_tracks = *tracks;
            let input = format!("{base}/{file}?video-retention={index}");
            let found = tools
                .analyze(vec![input], &settings.connection)
                .await
                .unwrap();
            assert_eq!(found.items.len(), 1, "{file}: {:?}", found.warnings);
            let report = tools
                .simulate_download_plan(
                    found.items.clone(),
                    choices.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let report = serde_json::to_value(report).unwrap();
            assert!(
                report["rows"][0]["sidecars"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| entry["kind"] == "conversionSource"),
                "{report}"
            );
            assert_eq!(queue.enqueue_again(found.items, choices).unwrap().added, 1);
        }
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let tasks = wait_for_finished(&queue).await;
        for (task, (file, format, retains, tracks)) in tasks.iter().zip(cases) {
            assert_eq!(
                task.status,
                Status::Done,
                "{file}/{format}: {:?}",
                task.error
            );
            let completed = crate::output_inventory::playback_file(task)
                .unwrap()
                .unwrap();
            assert_eq!(completed.extension().unwrap(), format);
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(task).unwrap()).unwrap();
            let files = inventory["files"].as_array().unwrap();
            assert_eq!(
                files.len(),
                1 + usize::from(retains) + if tracks { 2 } else { 0 },
                "{inventory}"
            );
            assert_eq!(
                files
                    .iter()
                    .filter(|file| file["sourceTrack"] == true)
                    .count(),
                if tracks { 2 } else { 0 },
                "{inventory}"
            );
            let retained = files.iter().find(|entry| entry["editingSource"] == true);
            assert_eq!(retained.is_some(), retains);
            if let Some(retained) = retained {
                let original =
                    crate::output_inventory::file(task, retained["name"].as_str().unwrap())
                        .unwrap();
                assert_eq!(retained["primary"], false);
                if tracks {
                    let merged = crate::history_merge::inspect_output(&original, ffprobe)
                        .await
                        .unwrap();
                    assert!(merged
                        .tracks
                        .iter()
                        .any(|track| track.codec.as_deref() == Some("h264")));
                    assert!(merged
                        .tracks
                        .iter()
                        .any(|track| track.codec.as_deref() == Some("aac")));
                } else {
                    let downloaded = client
                        .get(format!("{base}/{file}"))
                        .send()
                        .await
                        .unwrap()
                        .error_for_status()
                        .unwrap()
                        .bytes()
                        .await
                        .unwrap();
                    assert!(
                        fs::read(original).unwrap() == downloaded.as_ref(),
                        "{file}/{format}"
                    );
                }
            }
            if format == "webm" {
                let converted = crate::history_merge::inspect_output(&completed, ffprobe)
                    .await
                    .unwrap();
                assert!(converted
                    .tracks
                    .iter()
                    .any(|track| matches!(track.codec.as_deref(), Some("vp8" | "vp9"))));
            }
        }
    });
}

#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn retains_source_tracks_alongside_the_merged_video() {
    use crate::connection::{Connection, HlsDownloader};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").expect("local media fixture address");
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                ..Default::default()
            },
        };
        let queue = Queue::open(
            &directory.path().join("tracks.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let ffprobe = tools.ffmpeg_tools().unwrap().1;

        for (name, backend, keep, split, clip) in [
            ("source-dash.mpd", None, true, true, false),
            (
                "master.m3u8?tracks=ffmpeg",
                Some(HlsDownloader::Ffmpeg),
                true,
                true,
                false,
            ),
            (
                "master.m3u8?tracks=default",
                Some(HlsDownloader::Native),
                false,
                false,
                false,
            ),
            ("fixture.mp4", None, true, false, false),
            ("fixture.mp4?tracks=clip", None, true, false, true),
        ] {
            let mut recipe = options(Mode::Video);
            recipe.container = "mkv".into();
            recipe.keep_source_tracks = keep;
            recipe.transfer.hls_downloader = backend;
            recipe.transfer.keep_fragments = name == "source-dash.mpd";
            recipe.advanced.ascii_filenames = name == "source-dash.mpd";
            if clip {
                recipe.start = Some(2.0);
                recipe.end = Some(4.0);
            }
            let found = tools
                .analyze(vec![format!("{base}/{name}")], &settings.connection)
                .await
                .unwrap();
            assert_eq!(found.items.len(), 1, "{name}: {:?}", found.warnings);
            let preview = tools
                .simulate_download_plan(
                    found.items.clone(),
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let preview = &serde_json::to_value(preview).unwrap()["rows"][0];
            let has_track_folder = preview["sidecars"]
                .as_array()
                .is_some_and(|files| files.iter().any(|file| file["kind"] == "sourceTracks"));
            assert_eq!(has_track_folder, split, "{preview}");
            assert_eq!(queue.enqueue(found.items, recipe).unwrap().added, 1);
            let task = wait_for_finished(&queue).await.pop().unwrap();
            assert_eq!(task.status, Status::Done, "{name}: {:?}", task.error);
            let main = queue.output_path(&task.id).unwrap();
            assert_eq!(main.extension().unwrap(), "mkv");
            let main = crate::history_merge::inspect_output(&main, ffprobe)
                .await
                .unwrap();
            assert!(main.tracks.iter().any(|track| track.kind == "video"));
            assert!(main.tracks.iter().any(|track| track.kind == "audio"));
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(&task).unwrap()).unwrap();
            let files = inventory["files"].as_array().unwrap();
            let track_files = files
                .iter()
                .filter(|file| file["sourceTrack"] == true)
                .collect::<Vec<_>>();
            assert_eq!(track_files.len(), if split { 2 } else { 0 }, "{inventory}");
            assert_eq!(
                files.iter().filter(|file| file["primary"] == true).count(),
                1,
                "{inventory}"
            );
            assert_eq!(
                files.len(),
                1 + track_files.len() + usize::from(name == "source-dash.mpd")
            );
            for file in track_files {
                let relative = file["name"].as_str().unwrap();
                let path = crate::output_inventory::file(&task, relative).unwrap();
                let kind = file["kind"].as_str().unwrap();
                assert!(matches!(kind, "video" | "audio"));
                let stream = crate::history_merge::inspect_output(&path, ffprobe)
                    .await
                    .unwrap();
                assert_eq!(stream.tracks.len(), 1);
                assert_eq!(stream.tracks[0].kind, kind);
                if name == "source-dash.mpd" {
                    let representation = usize::from(kind == "audio");
                    let part = |suffix: String| {
                        client
                            .get(format!("{base}/source-dash-{representation}-{suffix}.m4s"))
                            .send()
                    };
                    let mut expected = part("init".into())
                        .await
                        .unwrap()
                        .error_for_status()
                        .unwrap()
                        .bytes()
                        .await
                        .unwrap()
                        .to_vec();
                    for index in 1..=100 {
                        let response = part(format!("{index:05}")).await.unwrap();
                        if response.status() == reqwest::StatusCode::NOT_FOUND {
                            break;
                        }
                        expected
                            .extend(response.error_for_status().unwrap().bytes().await.unwrap());
                    }
                    assert!(
                        fs::read(path).unwrap() == expected,
                        "original {kind} must match the downloaded bytes"
                    );
                }
            }
        }
    })
}

#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn raw_fragment_archives_match_hls_and_dash_transfers() {
    use crate::connection::{Connection, HlsDownloader};
    use sha2::{Digest, Sha256};
    use std::{collections::HashSet, io::Read};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").expect("local media fixture address");
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                ..Default::default()
            },
        };
        let queue = Queue::open(
            &directory.path().join("fragments.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut hls_expected = Vec::new();
        for manifest in ["video.m3u8", "audio.m3u8"] {
            let playlist = client
                .get(format!("{base}/{manifest}"))
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            for segment in playlist
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with('#'))
            {
                let bytes = client
                    .get(format!("{base}/{segment}"))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap();
                hls_expected.push(hex::encode(Sha256::digest(&bytes)));
            }
        }
        hls_expected.sort_unstable();
        for (name, backend, expected, ascii, clip) in [
            (
                "master.m3u8?fragments=native",
                Some(HlsDownloader::Native),
                true,
                false,
                false,
            ),
            ("source-dash.mpd", None, true, true, false),
            (
                "master.m3u8?fragments=ffmpeg",
                Some(HlsDownloader::Ffmpeg),
                false,
                false,
                false,
            ),
            (
                "master.m3u8?fragments=clip",
                Some(HlsDownloader::Native),
                false,
                false,
                true,
            ),
            ("fixture.mp4", None, false, false, false),
        ] {
            let found = tools
                .analyze(vec![format!("{base}/{name}")], &settings.connection)
                .await
                .unwrap();
            assert_eq!(found.items.len(), 1, "{name}: {:?}", found.warnings);
            let mut recipe = options(Mode::Video);
            recipe.transfer.keep_fragments = true;
            recipe.transfer.hls_downloader = backend;
            recipe.advanced.ascii_filenames = ascii;
            if clip {
                recipe.start = Some(2.);
                recipe.end = Some(4.);
            }
            let archive_name = crate::source_fragments::archive_name(ascii);
            let preview = tools
                .simulate_download_plan(
                    found.items.clone(),
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let item = &serde_json::to_value(preview).unwrap()["rows"][0];
            let has_plan = item["sidecars"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|file| file["kind"] == "sourceFragments" && file["name"] == archive_name)
            });
            assert_eq!(has_plan, expected, "{name}: {item}");
            assert_eq!(
                queue.enqueue(found.items, recipe).unwrap().added,
                1,
                "{name}"
            );
            let task = wait_for_finished(&queue).await.pop().unwrap();
            assert_eq!(task.status, Status::Done, "{name}: {:?}", task.error);
            let folder = crate::engine::published_dir(&task);
            let file = folder.join(archive_name);
            assert_eq!(file.is_file(), expected, "{name}");
            assert!(queue.output_path(&task.id).unwrap().is_file());
            assert!(
                fs::read_dir(&folder).unwrap().all(|file| {
                    let file = file.unwrap().file_name().to_string_lossy().into_owned();
                    !file.starts_with(".quickdownload-fragment-work")
                        && !file.contains(".part-Frag")
                }),
                "{name}"
            );
            if !expected {
                continue;
            }
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(&task).unwrap()).unwrap();
            assert!(
                inventory["files"].as_array().unwrap().iter().any(|file| {
                    file["kind"] == "sourceFragments"
                        && file["name"] == archive_name
                        && file["primary"] == false
                }),
                "{inventory}"
            );
            let (_alive, cancel) = tokio::sync::watch::channel(false);
            let verified = crate::history_delivery::verify(&file, cancel, |_| {}).unwrap();
            assert_eq!(serde_json::to_value(verified).unwrap()["issueCount"], 0);
            let mut zip = zip::ZipArchive::new(fs::File::open(file).unwrap()).unwrap();
            let manifest: Vec<serde_json::Value> =
                serde_json::from_reader(zip.by_name("fragments.json").unwrap()).unwrap();
            assert_eq!(zip.len(), manifest.len() + 2);
            let streams: HashSet<_> = manifest
                .iter()
                .map(|entry| entry["sourceFile"].as_str().unwrap())
                .collect();
            assert_eq!(streams.len(), 2, "{manifest:?}");
            let mut hashes = Vec::new();
            for entry in manifest {
                let mut content = Vec::new();
                zip.by_name(entry["file"].as_str().unwrap())
                    .unwrap()
                    .read_to_end(&mut content)
                    .unwrap();
                assert_eq!(entry["bytes"], content.len());
                let hash = hex::encode(Sha256::digest(content));
                assert_eq!(entry["sha256"], hash);
                hashes.push(hash);
            }
            hashes.sort_unstable();
            if backend == Some(HlsDownloader::Native) {
                assert_eq!(hashes, hls_expected);
            } else {
                for initialization in 0..=1 {
                    let bytes = client
                        .get(format!("{base}/source-dash-{initialization}-init.m4s"))
                        .send()
                        .await
                        .unwrap()
                        .error_for_status()
                        .unwrap()
                        .bytes()
                        .await
                        .unwrap();
                    assert!(
                        hashes.contains(&hex::encode(Sha256::digest(bytes))),
                        "{name}"
                    );
                }
            }
        }
    });
}

#[test]
#[ignore = "requires bundled tools and tests/transfer_fixture.py"]
fn raw_fragment_archive_includes_retained_segments_after_reopening_the_queue() {
    use crate::connection::{Connection, FragmentPolicy, HlsDownloader};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TRANSFER_TEST_BASE_URL").expect("local transfer fixture address");
        let run = Uuid::new_v4();
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                auto_retry_downloads: false,
                ..Default::default()
            },
        };
        let analysis = tools
            .analyze(
                vec![format!(
                    "{base}/transfer-hls-resume-fragments.m3u8?run={run}"
                )],
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), 1, "{:?}", analysis.warnings);
        let mut recipe = options(Mode::Video);
        recipe.transfer.keep_fragments = true;
        recipe.transfer.hls_downloader = Some(HlsDownloader::Native);
        recipe.transfer.fragment_policy = Some(FragmentPolicy::Abort);
        recipe.transfer.retries = Some(0);
        recipe.transfer.fragment_retries = Some(0);
        let db = directory.path().join("resume-fragments.sqlite3");
        let queue = Queue::open(&db, settings.clone(), tools.clone()).unwrap();
        assert_eq!(queue.enqueue(analysis.items, recipe).unwrap().added, 1);
        let failed = wait_for_finished(&queue).await.pop().unwrap();
        assert_eq!(failed.status, Status::Failed, "{:?}", failed.error);
        let staging = crate::engine::staging_dir(&failed);
        assert!(!staging.join("原始分片.zip").exists());
        let work = crate::source_fragments::prepare(&staging).unwrap();
        assert!(fs::read_dir(work).unwrap().any(|file| file
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".part-Frag1")));
        drop(queue);
        let queue = Queue::open(&db, settings, tools).unwrap();
        queue.action(&failed.id, "retry").unwrap();
        let completed = wait_for_finished(&queue).await.pop().unwrap();
        assert_eq!(completed.status, Status::Done, "{:?}", completed.error);
        let folder = crate::engine::published_dir(&completed);
        let mut zip =
            zip::ZipArchive::new(fs::File::open(folder.join("原始分片.zip")).unwrap()).unwrap();
        let manifest: Vec<serde_json::Value> =
            serde_json::from_reader(zip.by_name("fragments.json").unwrap()).unwrap();
        assert!(manifest.iter().any(|row| row["index"] == 1));
        assert!(manifest.iter().any(|row| row["index"] == 3));
        let stats = transfer_fixture_stats(&base, run).await;
        let route = &stats["hls-resume-fragments"];
        assert_eq!(route["0"]["attempts"], 1, "{stats}");
        assert_eq!(route["1"]["attempts"], 1, "{stats}");
        assert_eq!(route["2"]["attempts"], 2, "{stats}");
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn extractor_settings_reach_the_engine_for_link_playlist_preview_and_download() {
    use crate::connection::{Connection, ExtractorRetry, RetryDelay};
    use std::os::unix::fs::{symlink, PermissionsExt};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let actual = Tools::discover(&resources, directory.path().join("actual-cache"));
        let (ffmpeg, ffprobe) = actual.ffmpeg_tools().unwrap();
        let tool_directory = directory.path().join("tools");
        fs::create_dir(&tool_directory).unwrap();
        symlink(ffmpeg, tool_directory.join("ffmpeg")).unwrap();
        symlink(ffprobe, tool_directory.join("ffprobe")).unwrap();
        let log = directory.path().join("arguments.log");
        let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let wrapper = tool_directory.join("yt-dlp");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {}\nexec {} \"$@\"\n",
                quote(&log),
                quote(actual.yt_dlp_path().unwrap()),
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(directory.path(), directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").expect("local media fixture address");
        let site = crate::site_limits::site_for_url(&base).unwrap();
        let link = format!("{base}/fixture.mp4");
        let expect_policy = |count: &str, delay: Option<&str>, overrides: bool| {
            let text = fs::read_to_string(&log).unwrap();
            let args = text.lines().collect::<Vec<_>>();
            assert_eq!(
                args.iter()
                    .filter(|option| **option == "--extractor-retries")
                    .count(),
                1
            );
            assert!(args
                .windows(2)
                .any(|pair| pair == ["--extractor-retries", count]));
            let retries = args
                .windows(2)
                .find(|pair| pair[0] == "--retry-sleep" && pair[1].starts_with("extractor:"));
            assert_eq!(retries.map(|pair| pair[1]), delay);
            let arguments = args.windows(2).find(|pair| pair[0] == "--extractor-args");
            assert_eq!(
                arguments.map(|pair| pair[1]),
                overrides.then_some("generic:variant_query=fixture=present")
            );
        };
        let mut connection = Connection {
            direct: true,
            extractor_retry: Some(ExtractorRetry {
                count: 2,
                delay: Some(RetryDelay::Fixed { seconds: 1 }),
            }),
            ..Default::default()
        };
        assert_eq!(
            tools
                .analyze(vec![link.clone()], &connection)
                .await
                .unwrap()
                .items
                .len(),
            1
        );
        expect_policy("2", Some("extractor:1"), false);
        connection
            .site_extractor_arguments
            .insert(site.clone(), "Generic:variant-query=fixture=present".into());
        connection.site_extractor_retries.insert(
            site,
            ExtractorRetry {
                count: 3,
                delay: Some(RetryDelay::Linear {
                    initial_seconds: 2,
                    max_seconds: 9,
                    step_seconds: 2,
                }),
            },
        );
        let analysis = tools.analyze(vec![link], &connection).await.unwrap();
        expect_policy("3", Some("extractor:linear=2:9:2"), true);
        let scan = tools
            .scan_subscription(&format!("{base}/subscription.xml"), 2, None, &connection)
            .await
            .unwrap();
        assert!(!scan.analysis.items.is_empty());
        expect_policy("3", Some("extractor:linear=2:9:2"), true);
        let mut recipe = options(Mode::Video);
        recipe.transfer.extractor_retry = Some(ExtractorRetry {
            count: 4,
            delay: Some(RetryDelay::Exponential {
                initial_seconds: 1,
                max_seconds: 8,
            }),
        });
        let preview = tools
            .simulate_download_plan(
                analysis.items.clone(),
                recipe.clone(),
                connection.clone(),
                None,
            )
            .await
            .unwrap();
        let preview = serde_json::to_value(preview).unwrap();
        assert!(preview["rows"][0]["warning"].is_null(), "{preview}");
        expect_policy("4", Some("extractor:exp=1:8:2"), true);
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection,
        };
        let database = directory.path().join("extractor.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        recipe.transfer.extractor_retry = Some(ExtractorRetry {
            count: 0,
            delay: None,
        });
        queue.enqueue(analysis.items, recipe).unwrap();
        let task = wait_for_finished(&queue).await.pop().unwrap();
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        assert!(queue.output_path(&task.id).unwrap().is_file());
        expect_policy("0", None, true);
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(
            reopened
                .settings()
                .connection
                .site_extractor_arguments
                .len(),
            1
        );
        assert_eq!(
            reopened.settings().connection.site_extractor_retries.len(),
            1
        );
        assert_eq!(
            reopened.snapshot().tasks[0]
                .options
                .transfer
                .extractor_retry
                .unwrap()
                .count,
            0
        );
    });
}

#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn website_request_headers_reach_preview_and_media_without_affecting_other_sites() {
    use crate::connection::{Connection, SiteRequestHeaders};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").expect("local media fixture address");
        let guarded = format!("{base}/header-protected.mp4");
        let peer = format!("{}/header-free.mp4", base.replace("127.0.0.1", "localhost"));
        let mut settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                ..Default::default()
            },
        };
        assert!(tools
            .analyze(vec![guarded.clone()], &settings.connection)
            .await
            .unwrap()
            .items
            .is_empty());
        let database = directory.path().join("headers.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        settings.connection.site_request_headers.insert(
            crate::site_limits::site_for_url(&guarded).unwrap(),
            SiteRequestHeaders {
                referer: Some("https://media.example.test/lesson?id=42".into()),
                user_agent: Some("QuickDownload fixture/1.0".into()),
            },
        );
        queue.save_settings(settings.clone()).unwrap();
        drop(queue);
        let queue = Queue::open(&database, settings, tools.clone()).unwrap();
        let connection = queue.settings().connection;
        assert_eq!(connection.site_request_headers.len(), 1);
        let analysis = tools
            .analyze(vec![guarded, peer], &connection)
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), 2, "{:?}", analysis.warnings);
        let recipe = options(Mode::Video);
        let plan = tools
            .simulate_download_plan(analysis.items.clone(), recipe.clone(), connection, None)
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        let rows = plan["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row["warning"].is_null()), "{plan}");
        queue.enqueue(analysis.items, recipe).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 2);
        let payload = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{base}/fixture.mp4"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        for task in tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let output = queue.output_path(&task.id).unwrap();
            assert_eq!(fs::read(output).unwrap().as_slice(), payload.as_ref());
        }
    });
}

#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn website_connection_overrides_route_mixed_downloads_after_restart() {
    use crate::connection::{Connection, SiteNetwork};

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: Connection::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let database = root.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue
            .save_settings(Settings {
                connection: Connection {
                    proxy: Some("http://127.0.0.1:1".into()),
                    retries: 0,
                    site_networks: [
                        (
                            crate::site_limits::site_for_url(&base).unwrap(),
                            SiteNetwork::Direct,
                        ),
                        (
                            "proxy-media.invalid".into(),
                            SiteNetwork::Proxy { url: base.clone() },
                        ),
                    ]
                    .into(),
                    ..Connection::default()
                },
                ..settings.clone()
            })
            .unwrap();
        drop(queue);
        let queue = Queue::open(&database, settings, tools.clone()).unwrap();
        let connection = queue.settings().connection;
        let direct = format!("{base}/fixture.mp4");
        let proxied = "http://proxy-media.invalid/proxied-fixture.mp4".to_owned();
        let report = tools
            .analyze(vec![direct.clone(), proxied.clone()], &connection)
            .await
            .unwrap();
        assert_eq!(report.items.len(), 2, "{:?}", report.warnings);
        assert_eq!(report.items[0].url, direct);
        assert_eq!(report.items[1].url, proxied);
        let recipe = options(Mode::Video);
        let plan = tools
            .simulate_download_plan(report.items.clone(), recipe.clone(), connection, None)
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert!(plan["rows"].as_array().unwrap().iter().all(|row| row["warning"].is_null() && !row["files"].as_array().unwrap().is_empty()), "{plan}");
        assert_eq!(queue.enqueue(report.items, recipe).unwrap().added, 2);
        let tasks = wait_for_finished(&queue).await;
        for task in &tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            assert!(queue.output_path(&task.id).unwrap().is_file());
        }
        let direct = fs::read(queue.output_path(&tasks[0].id).unwrap()).unwrap();
        let proxied = fs::read(queue.output_path(&tasks[1].id).unwrap()).unwrap();
        assert_eq!(direct, proxied);
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires bundled tools, Python and tests/media_fixture.py"]
fn chapter_sidecars_match_preview_and_preserve_source_time_through_clips() {
    use crate::{chapter_export::Format, clips::ClipRange};
    use serde_json::json;
    use std::os::unix::fs::{symlink, PermissionsExt};

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let bundled = Tools::discover(
            &PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap()),
            root.path().join("bundled-cache"),
        );
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let chapter_url = format!("{base}/chapters-test");
        let source = format!("{base}/fixture.mp4");
        let info = root.path().join("source.json");
        fs::write(
            &info,
            json!({
                "id": "chapter-test", "title": "测试课程", "duration": 6,
                "url": source, "webpage_url": chapter_url, "ext": "mp4",
                "extractor": "generic", "extractor_key": "Generic",
                "chapters": [
                    {"title": "开场", "start_time": 0.0, "end_time": 1.267},
                    {"title": "讲解", "start_time": 1.267, "end_time": 6.0},
                ]
            })
            .to_string(),
        )
        .unwrap();
        let harness = root.path().join("fixture-resources");
        let bin = harness.join("tools");
        fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join("yt-dlp");
        fs::write(&wrapper, format!(
            "#!/usr/bin/env python3\nimport os, sys\nreal = {}\nargs = sys.argv[1:]\nif args[-2:] == ['--', {}]:\n    args = args[:-2] + ['--load-info-json', {}]\nos.execv(real, [real, *args])\n",
            serde_json::to_string(&bundled.yt_dlp_path().unwrap()).unwrap(),
            serde_json::to_string(&chapter_url).unwrap(),
            serde_json::to_string(&info).unwrap(),
        )).unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        let (ffmpeg, ffprobe) = bundled.ffmpeg_tools().unwrap();
        symlink(ffmpeg, bin.join("ffmpeg")).unwrap();
        symlink(ffprobe, bin.join("ffprobe")).unwrap();
        let tools = Tools::discover(&harness, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let analysis = tools
            .analyze(vec![chapter_url, source], &settings.connection)
            .await
            .unwrap();
        let [with_chapters, plain] = analysis.items.as_slice() else {
            panic!("{:?}", analysis.warnings)
        };
        assert_eq!(with_chapters.chapters.len(), 2);
        assert!(plain.chapters.is_empty());
        let mut clipped = options(Mode::Video);
        clipped.clips = vec![
            ClipRange {
                start: 2.0,
                end: 3.5,
            },
            ClipRange {
                start: 4.0,
                end: 5.0,
            },
        ];
        clipped.advanced.chapter_sidecar = Some(Format::Csv);
        let plan = tools
            .simulate_download_plan(
                vec![with_chapters.clone(), plain.clone()],
                clipped.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(
            plan["rows"][0]["sidecars"],
            json!([{ "name": "来源章节.csv", "kind": "chapters" }])
        );
        assert!(plan["rows"][1]["warning"]
            .as_str()
            .unwrap()
            .contains("没有提供可保存的章节"));

        let mut metadata_only = options(Mode::Pack);
        metadata_only.pack_video = false;
        metadata_only.pack_subtitles = false;
        metadata_only.pack_cover = false;
        metadata_only.pack_description = false;
        metadata_only.advanced.chapter_sidecar = Some(Format::Txt);
        metadata_only.advanced.ascii_filenames = true;
        let queue = Queue::open(&root.path().join("queue.sqlite3"), settings, tools).unwrap();
        queue.set_paused(true).unwrap();
        queue
            .enqueue(vec![with_chapters.clone(), plain.clone()], clipped)
            .unwrap();
        queue
            .enqueue(vec![with_chapters.clone(), plain.clone()], metadata_only)
            .unwrap();
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        let first = queue.output_path(&tasks[0].id).unwrap();
        let data = fs::read_to_string(first.join("来源章节.csv")).unwrap();
        assert!(data.contains("\"开场\",\"00:00:00.000\",\"00:00:01.267\""));
        assert!(data.contains("\"讲解\",\"00:00:01.267\",\"00:00:06.000\""));
        let files =
            serde_json::to_value(crate::output_inventory::inventory(&tasks[0]).unwrap()).unwrap();
        assert!(files["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["name"] == "来源章节.csv"
                && file["kind"] == "details"
                && file["primary"] == false));
        assert_eq!(tasks[1].status, Status::Done, "{:?}", tasks[1].error);
        assert!(!queue
            .output_path(&tasks[1].id)
            .unwrap()
            .join("来源章节.csv")
            .exists());
        assert_eq!(tasks[2].status, Status::Done, "{:?}", tasks[2].error);
        let metadata = queue.output_path(&tasks[2].id).unwrap();
        let text = fs::read_to_string(metadata.join("source-chapters.txt")).unwrap();
        assert_eq!(text, "00:00:00.000 开场\n00:00:01.267 讲解\n");
        assert!(!fs::read_dir(metadata).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".mp4")));
        assert_eq!(tasks[3].status, Status::Failed);
        assert_eq!(
            tasks[3].error.as_deref(),
            Some("来源没有提供可保存的章节时间")
        );
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn batch_success_cap_counts_saved_tasks_and_is_reused_after_restart() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: root.path().join("media").to_string_lossy().into(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                retries: 0,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let urls = [
            "muxed-fr.mp4",
            "fixture.mp4",
            "editing-source.mp4",
            "picture-sdr.mp4",
            "picture-hdr.webm",
        ]
        .map(|path| format!("{base}/{path}"));
        let report = tools
            .analyze(urls.into(), &settings.connection)
            .await
            .unwrap();
        let [archived, filtered, short, other_short, last]: [_; 5] =
            report.items.try_into().expect("five test media");
        assert!(!archived.archive_keys.is_empty());
        let record = root.path().join("archive.txt");
        fs::write(&record, archived.archive_keys.join("\n") + "\n").unwrap();
        let broken = crate::model::MediaItem {
            url: format!("{base}/succeeds-never.mp4"),
            title: "失败的输入".into(),
            archive_keys: Vec::new(),
            ..short.clone()
        };
        let mut recipe = options(Mode::Video);
        recipe.container = "mkv".into();
        recipe.selection.filters = vec!["id!=fixture".into()];
        let database = root.path().join("queue.sqlite3");
        let open = || Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let queue = open();
        queue.set_paused(true).unwrap();
        queue.import_archive(&record).unwrap();
        queue.set_archive_skipping(true).unwrap();
        queue
            .enqueue_items(
                vec![archived, filtered, broken, short, other_short, last],
                recipe,
                None,
                None,
                false,
                crate::queue::BatchOptions {
                    success_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        let id = queue.snapshot().tasks[0].batch_id.clone().unwrap();
        queue.set_paused(false).unwrap();
        let halted = tokio::time::timeout(Duration::from_secs(35), async {
            loop {
                let current = queue.snapshot();
                if current.download_batches[&id].stopped() && !queue.has_workers() {
                    break current;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "Unexpected batch statuses: {:?}",
                queue
                    .snapshot()
                    .tasks
                    .iter()
                    .map(|task| (&task.item.title, task.status, &task.error))
                    .collect::<Vec<_>>()
            )
        });
        assert_eq!(halted.download_batches[&id].completed, 2);
        assert_eq!(
            halted
                .tasks
                .iter()
                .map(|task| task.status)
                .collect::<Vec<_>>(),
            [
                Status::Archived,
                Status::Filtered,
                Status::Failed,
                Status::Done,
                Status::Done,
                Status::Waiting
            ]
        );
        drop(queue);

        let queue = open();
        queue.kick();
        assert!(!queue.has_workers());
        assert_eq!(queue.snapshot().download_batches[&id].completed, 2);
        queue.resume_download_batch(&id).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished[5].status, Status::Done);
        assert!(queue.output_path(&finished[5].id).unwrap().is_file());
        assert_eq!(queue.snapshot().download_batches[&id].completed, 1);
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn rolling_publication_dates_match_download_preview_and_use_fresh_source_metadata() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: root.path().join("media").to_string_lossy().into(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let url = format!("{base}/fixture.mp4");
        let media = tools
            .analyze(vec![url.clone()], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let today = chrono::Utc::now().date_naive();
        let mut items: Vec<_> = [-2, -1, 0, 1]
            .into_iter()
            .map(|offset| crate::model::MediaItem {
                url: format!("{url}?recent={offset}"),
                published_on: Some((today + chrono::TimeDelta::days(offset)).to_string()),
                ..media.clone()
            })
            .collect();
        items.push(crate::model::MediaItem {
            url: format!("{base}/subscription.xml"),
            playlist_index: Some(125),
            source_index: Some(125),
            published_on: Some(today.to_string()),
            ..media
        });
        let mut recipe = options(Mode::Video);
        recipe.selection.recent_days = Some(2);
        let plan = tools
            .simulate_download_plan(
                items.clone(),
                recipe.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(
            plan["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["filtered"].as_bool() == Some(true))
                .collect::<Vec<_>>(),
            [true, false, false, true, true],
            "{plan}"
        );
        for index in [1, 2] {
            assert!(
                !plan["rows"][index]["files"].as_array().unwrap().is_empty(),
                "{plan}"
            );
        }
        let queue = Queue::open(&root.path().join("queue.sqlite3"), settings, tools).unwrap();
        assert_eq!(queue.enqueue(items, recipe).unwrap().added, 5);
        let finished = wait_for_finished(&queue).await;
        assert_eq!(
            finished.iter().map(|task| task.status).collect::<Vec<_>>(),
            [
                Status::Filtered,
                Status::Done,
                Status::Done,
                Status::Filtered,
                Status::Filtered
            ]
        );
        for index in [1, 2] {
            assert!(queue.output_path(&finished[index].id).unwrap().is_file());
        }
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn filter_pause_preserves_order_and_keeps_the_rest_of_the_batch_across_restart() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: root.path().join("media").to_string_lossy().into(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let urls = [
            "muxed-fr.mp4",
            "fixture.mp4",
            "editing-source.mp4",
            "picture-sdr.mp4",
        ]
        .map(|path| format!("{base}/{path}"));
        let [first, filtered, last, unrelated]: [_; 4] = tools
            .analyze(urls.into(), &settings.connection)
            .await
            .unwrap()
            .items
            .try_into()
            .expect("four test media");
        let boundary = filtered.title.clone();
        let items = vec![first, filtered, last];
        let mut recipe = options(Mode::Video);
        recipe.selection.filters = vec!["id!=fixture".into()];
        let guard = || crate::queue::BatchOptions {
            stop_on_filtered: true,
            failure_limit: Some(1),
            ..Default::default()
        };
        let database = root.path().join("queue.sqlite3");
        let open = || Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let queue = open();
        assert!(queue
            .preview_items(items.clone(), options(Mode::Video), None, None, guard())
            .is_err());
        let simulated = tools
            .simulate_download_plan(
                items.clone(),
                recipe.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let simulated = serde_json::to_value(simulated).unwrap();
        assert_eq!(simulated["rows"][1]["filtered"], true, "{simulated}");
        queue.set_paused(true).unwrap();
        queue
            .enqueue_items(items, recipe, None, None, false, guard())
            .unwrap();
        queue
            .enqueue(vec![unrelated], options(Mode::Video))
            .unwrap();
        let saved = queue.snapshot();
        let id = saved.tasks[0].batch_id.clone().unwrap();
        assert!(queue.action(&saved.tasks[2].id, "prioritize").is_err());
        queue.set_paused(false).unwrap();
        let halted = tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let snapshot = queue.snapshot();
                if snapshot.download_batches[&id].stopped() && !queue.has_workers() {
                    break snapshot;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        })
        .await
        .expect("first rejected source should pause only its batch");
        let batch = &halted.download_batches[&id];
        assert_eq!(batch.filter_boundary.as_deref(), Some(boundary.as_str()));
        assert_eq!(batch.failures, 0);
        assert_eq!(
            halted
                .tasks
                .iter()
                .map(|task| task.status)
                .collect::<Vec<_>>(),
            [
                Status::Done,
                Status::Filtered,
                Status::Waiting,
                Status::Done
            ]
        );
        assert!(halted.tasks[2].output_path.is_none());
        drop(queue);

        let queue = open();
        queue.kick();
        assert!(!queue.has_workers());
        assert_eq!(
            queue.snapshot().download_batches[&id]
                .filter_boundary
                .as_deref(),
            Some(boundary.as_str())
        );
        queue.resume_download_batch(&id).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished[1].status, Status::Filtered);
        assert_eq!(finished[2].status, Status::Done);
        assert!(queue.output_path(&finished[2].id).unwrap().is_file());
        assert!(queue.snapshot().download_batches[&id]
            .filter_boundary
            .is_none());
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn archive_boundaries_include_local_duplicates_and_late_metadata_matches() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: root.path().join("media").to_string_lossy().into(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let (first, prior, mut late, last) = {
            let urls = [
                "editing-source.mp4",
                "fixture.mp4",
                "original.mkv",
                "dual-audio.mkv",
            ]
            .map(|path| format!("{base}/{path}"));
            let report = tools
                .analyze(urls.into(), &settings.connection)
                .await
                .unwrap();
            let [first, prior, late, last]: [_; 4] =
                report.items.try_into().expect("four media fixtures");
            (first, prior, late, last)
        };
        assert!(!prior.archive_keys.is_empty() && !late.archive_keys.is_empty());
        let record = root.path().join("archive.txt");
        fs::write(&record, late.archive_keys.join("\n") + "\n").unwrap();
        late.archive_keys.clear();
        let recipe = options(Mode::Video);
        let database = root.path().join("queue.sqlite3");
        let open = || Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let queue = open();
        queue.enqueue(vec![prior.clone()], recipe.clone()).unwrap();
        let completed = wait_for_finished(&queue).await;
        assert_eq!(completed[0].status, Status::Done);
        assert!(prior
            .archive_keys
            .iter()
            .any(|key| queue.archive_entries().unwrap().contains(key)));
        queue.import_archive(&record).unwrap();
        assert!(!queue.archive_info().unwrap().skipping);
        queue.set_paused(true).unwrap();
        let guard = || crate::queue::BatchOptions {
            stop_on_archive: true,
            ..Default::default()
        };
        let selected = vec![first, prior.clone(), late.clone(), last];

        let plan = queue
            .preview_items(selected.clone(), recipe.clone(), None, None, guard())
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(plan["checksArchive"], true);
        assert_eq!(plan["rows"][1]["archived"], true);
        assert_eq!(plan["rows"][1]["duplicate"], false);
        assert!(plan["rows"][2]["archived"].is_null());
        assert_eq!(queue.snapshot().tasks.len(), 1);
        assert_eq!(
            queue
                .enqueue_items(selected, recipe.clone(), None, None, false, guard())
                .unwrap()
                .added,
            4
        );
        // An unrelated task can still save the same archived source because global skipping is off.
        let mut other = recipe;
        other.container = "mkv".into();
        queue.enqueue(vec![late.clone()], other).unwrap();
        let id = queue.snapshot().tasks[1].batch_id.clone().unwrap();
        queue.set_paused(false).unwrap();

        async fn wait_boundary(queue: &Queue, id: &str, title: &str) -> crate::model::Snapshot {
            tokio::time::timeout(Duration::from_secs(25), async {
                loop {
                    let snapshot = queue.snapshot();
                    if snapshot.download_batches[id].archive_boundary.as_deref() == Some(title)
                        && !queue.has_workers()
                    {
                        return snapshot;
                    }
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "Did not reach {title}; got {:?}",
                    queue
                        .snapshot()
                        .tasks
                        .iter()
                        .map(|task| (task.item.title.as_str(), task.status, task.error.as_deref()))
                        .collect::<Vec<_>>()
                )
            })
        }

        let stopped = wait_boundary(&queue, &id, &prior.title).await;
        assert_eq!(
            stopped
                .tasks
                .iter()
                .map(|task| task.status)
                .collect::<Vec<_>>(),
            [
                Status::Done,
                Status::Done,
                Status::Archived,
                Status::Waiting,
                Status::Waiting,
                Status::Done
            ]
        );
        assert!(stopped.tasks[2].output_path.is_none());
        drop(queue);
        let queue = open();
        queue.kick();
        assert!(wait_boundary(&queue, &id, &prior.title)
            .await
            .download_batches[&id]
            .stopped());
        queue.resume_download_batch(&id).unwrap();
        let stopped = wait_boundary(&queue, &id, &late.title).await;
        assert_eq!(stopped.tasks[3].status, Status::Archived);
        assert_eq!(stopped.tasks[4].status, Status::Waiting);
        queue.resume_download_batch(&id).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished[4].status, Status::Done);
        assert!(queue.output_path(&finished[4].id).unwrap().is_file());
        assert!(!queue.archive_info().unwrap().skipping);
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn guarded_batch_pauses_only_its_own_work_and_resumes_after_reopen() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: root.path().join("media").to_string_lossy().into(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                retries: 0,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let original = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let item = |file: &str, title: &str| crate::model::MediaItem {
            url: format!("{base}/{file}"),
            title: title.into(),
            media_id: Some(title.into()),
            ..original.clone()
        };
        let bad = item("missing-batch-first.mp4", "先失败");
        let good = item("fixture.mp4?batch=1", "本批第一条成品");
        let bad_again = item("missing-batch-later.mp4", "再次失败");
        let later = item("fixture.mp4?batch=2", "本批第二条成品");
        let unrelated = item("fixture.mp4?elsewhere", "其他批次");
        let recipe = options(Mode::Video);
        let database = root.path().join("queue.sqlite3");
        let open = || Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let queue = open();
        queue.set_paused(true).unwrap();
        let guarded = |limit| crate::queue::BatchOptions {
            failure_limit: Some(limit),
            ..Default::default()
        };
        let items = vec![bad, good, bad_again, later];
        assert!(queue
            .preview_items(items.clone(), recipe.clone(), None, None, guarded(0))
            .is_err());
        assert_eq!(
            queue
                .enqueue_items(items.clone(), recipe.clone(), None, None, false, guarded(1))
                .unwrap()
                .added,
            4
        );
        assert_eq!(
            queue
                .enqueue_items(items, recipe.clone(), None, None, false, guarded(1))
                .unwrap()
                .added,
            0
        );
        assert_eq!(
            queue
                .enqueue(vec![unrelated], recipe.clone())
                .unwrap()
                .added,
            1
        );
        let before = queue.snapshot();
        assert_eq!(before.download_batches.len(), 1);
        let (id, batch) = before.download_batches.first_key_value().unwrap();
        assert_eq!(batch.failures, 0);
        assert!(before.tasks[..4]
            .iter()
            .all(|task| task.batch_id.as_ref() == Some(id)));
        assert!(before.tasks[4].batch_id.is_none());
        let id = id.clone();
        queue.set_paused(false).unwrap();

        async fn settle(queue: &Queue, expected: [Status; 5]) -> crate::model::Snapshot {
            tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let snapshot = queue.snapshot();
                    let actual: Vec<_> = snapshot.tasks.iter().map(|task| task.status).collect();
                    if actual == expected {
                        return snapshot;
                    }
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "unexpected statuses: {:?}",
                    queue
                        .snapshot()
                        .tasks
                        .iter()
                        .map(|task| (&task.item.title, task.status, &task.error))
                        .collect::<Vec<_>>()
                )
            })
        }

        let expected = [
            Status::Failed,
            Status::Waiting,
            Status::Waiting,
            Status::Waiting,
            Status::Done,
        ];
        let halted = settle(&queue, expected).await;
        assert!(halted.download_batches[&id].stopped());
        assert!(!halted.paused);
        assert!(queue.action(&halted.tasks[1].id, "prioritize").is_err());
        drop(queue);

        let queue = open();
        queue.kick();
        assert_eq!(
            settle(&queue, expected).await.download_batches[&id].failures,
            1
        );
        queue.resume_download_batch(&id).unwrap();
        let halted_again = settle(
            &queue,
            [
                Status::Failed,
                Status::Done,
                Status::Failed,
                Status::Waiting,
                Status::Done,
            ],
        )
        .await;
        assert_eq!(halted_again.download_batches[&id].failures, 1);
        let failed = &halted_again.tasks[2];
        let replacement_id = queue
            .retry_with_options(&failed.id, failed.item.clone(), recipe, None, false, None)
            .unwrap();
        let held_retry = &queue.snapshot().tasks[2];
        assert_eq!(held_retry.id, replacement_id);
        assert_eq!(held_retry.status, Status::Waiting);
        assert_eq!(held_retry.batch_id.as_deref(), Some(id.as_str()));
        queue.action(&replacement_id, "remove").unwrap();
        queue.resume_download_batch(&id).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished[2].status, Status::Done);
        assert!(queue.output_path(&finished[2].id).unwrap().is_file());
        assert_eq!(queue.snapshot().download_batches[&id].failures, 0);
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and FFmpeg with tests/media_fixture.py"]
fn file_times_follow_download_policy_in_materials_and_remuxing() {
    tauri::async_runtime::block_on(async {
        use crate::file_times::{seconds_since_epoch, Policy, PublicationIssue};
        use chrono::{Local, TimeZone};

        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let urls = |path| format!("{base}/{path}");
        let analysis = tools
            .analyze(
                vec![urls("page.html"), urls("subscription.xml")],
                &Default::default(),
            )
            .await
            .unwrap();
        let mut page = analysis
            .items
            .iter()
            .find(|item| item.url == urls("page.html"))
            .unwrap()
            .clone();
        let feed_entry = analysis
            .items
            .iter()
            .find(|item| item.source_index == Some(1) && item.playlist_title.is_some())
            .unwrap();
        assert_eq!(feed_entry.published_on.as_deref(), Some("2023-05-21"));
        page.source_index = feed_entry.source_index;
        page.published_on.clone_from(&feed_entry.published_on);
        let expected = Local
            .with_ymd_and_hms(2023, 5, 21, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        let mut direct_analysis = tools
            .analyze(vec![urls("archived-media.mp4")], &Default::default())
            .await
            .unwrap();
        let direct = direct_analysis
            .items
            .pop()
            .unwrap_or_else(|| panic!("{:?}", direct_analysis.warnings));

        let settings = Settings {
            destination: directory
                .path()
                .join("downloads")
                .to_string_lossy()
                .into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            connection: Default::default(),
            transcription: Default::default(),
        };
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut published = options(Mode::Pack);
        published.pack_audio = true;
        published.subtitle_language = Some("en".into());
        published.advanced.file_time = Some(Policy::Published);
        published.size_limits = crate::size_limits::SizeLimits {
            scope: crate::size_limits::SizeScope::Output,
            min_kib: None,
            max_kib: Some(1),
        };
        assert_eq!(queue.enqueue(vec![page], published).unwrap().added, 1);
        let mut missing = options(Mode::Video);
        missing.advanced.file_time = Some(Policy::Published);
        assert_eq!(
            queue.enqueue(vec![direct.clone()], missing).unwrap().added,
            1
        );
        let mut server = options(Mode::Pack);
        server.pack_cover = false;
        server.pack_description = false;
        server.pack_subtitles = false;
        server.pack_audio = true;
        server.edit_compatible_mp4 = true;
        server.advanced.file_time = Some(Policy::Server);
        assert_eq!(queue.enqueue(vec![direct], server).unwrap().added, 1);
        let tasks = wait_for_finished(&queue).await;
        let limited = tasks
            .iter()
            .find(|task| task.item.url == urls("page.html"))
            .unwrap();
        assert_eq!(limited.status, Status::Limited, "{:?}", limited.error);
        let timestamp = limited.publication_time.unwrap();
        assert_eq!(timestamp.modified_at, Some(expected));
        assert_eq!(timestamp.issue, None);
        let fallback = tasks
            .iter()
            .find(|task| task.options.mode == Mode::Video)
            .unwrap();
        assert_eq!(fallback.status, Status::Done, "{:?}", fallback.error);
        assert_eq!(
            fallback.publication_time.unwrap().issue,
            Some(PublicationIssue::Unavailable)
        );
        let modified = |path: &std::path::Path| {
            seconds_since_epoch(fs::metadata(path).unwrap().modified().unwrap()).unwrap()
        };
        assert!(modified(&queue.output_path(&fallback.id).unwrap()) > expected);
        let server = tasks
            .iter()
            .find(|task| task.options.advanced.file_time == Some(Policy::Server))
            .unwrap();
        assert_eq!(server.status, Status::Done, "{:?}", server.error);
        let server_inventory =
            serde_json::to_value(crate::output_inventory::inventory(server).unwrap()).unwrap();
        let files = server_inventory["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "{server_inventory}");
        assert!(
            files.iter().all(|file| file["modifiedAt"] == 978307200),
            "{server_inventory}"
        );

        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        reopened.action(&limited.id, "retry_limited").unwrap();
        let done = reopened.finished_task(&limited.id).unwrap();
        assert_eq!(done.status, Status::Done);
        assert_eq!(done.publication_time, Some(timestamp));
        assert!(done.completed_at.unwrap() > expected as u64);
        assert_eq!(modified(&crate::engine::published_dir(&done)), expected);
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(&done).unwrap()).unwrap();
        let files = inventory["files"].as_array().unwrap();
        assert!(files.len() >= 4, "{inventory}");
        assert!(
            files.iter().all(|file| file["modifiedAt"] == expected),
            "{inventory}"
        );
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and the local media fixture"]
fn batch_details_preserve_source_positions_and_keep_results_after_individual_failure() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let connection = Default::default();
        let analysis = tools
            .analyze(
                vec![
                    format!("{base}/page.html"),
                    format!("{base}/master.m3u8"),
                    format!("{base}/page-selection.html"),
                ],
                &connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), 3, "{:?}", analysis.warnings);
        let mut flat = analysis.items[0].clone();
        assert_eq!(flat.view_count, None);
        flat.is_flat = true;
        flat.subtitles.clear();
        flat.source_index = Some(7);
        flat.view_count = Some(73);
        let mut missing = flat.clone();
        missing.url = format!("{base}/unavailable-for-detail-test.mp4");
        missing.title = "Missing fixture".into();
        let mut invalid_link = flat.clone();
        invalid_link.url = "file:///invalid-detail.mp4".into();
        invalid_link.title = "Invalid source link".into();
        let full = analysis.items[1].clone();
        let mut invalid_number = full.clone();
        invalid_number.playlist_index = Some(0);
        invalid_number.title = "Invalid playlist number".into();
        let mut with_views = analysis.items[2].clone();
        assert_eq!(with_views.view_count, Some(1200));
        with_views.is_flat = true;
        with_views.source_index = Some(8);
        with_views.view_count = None;
        let report = tools
            .batch_media_details(
                vec![
                    flat.clone(),
                    invalid_link,
                    missing,
                    full.clone(),
                    flat.clone(),
                    invalid_number,
                    with_views.clone(),
                ],
                &connection,
                None,
            )
            .await
            .unwrap();
        assert_eq!(report.items.len(), 3, "{:?}", report.warnings);
        assert_eq!(report.items[0].identity(), flat.identity());
        assert_eq!(report.items[0].source_index, Some(7));
        assert!(!report.items[0].is_flat);
        assert_eq!(report.items[0].subtitles.len(), 2);
        assert_eq!(report.items[0].view_count, Some(73));
        assert_eq!(report.items[1].identity(), full.identity());
        assert!(report.items[1].heights.contains(&360));
        assert_eq!(report.items[2].identity(), with_views.identity());
        assert_eq!(report.items[2].source_index, Some(8));
        assert_eq!(report.items[2].view_count, Some(1200));
        assert_eq!(report.warnings.len(), 3);
        assert_eq!(
            report.warnings[0],
            "Invalid source link · 条目包含无效链接或播放列表编号"
        );
        assert!(report.warnings[1].starts_with("Missing fixture"));
        assert!(!report.warnings[1].contains(&base));
        assert_eq!(
            report.warnings[2],
            "Invalid playlist number · 条目包含无效链接或播放列表编号"
        );
        assert!(tools
            .batch_media_details(vec![flat; 21], &connection, None)
            .await
            .is_err());
        assert!(!temp.path().join("Downloads").exists());
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg and the local source media fixture"]
fn size_limits_block_native_http_and_retain_finished_output_until_confirmed() {
    use crate::size_limits::{SizeDirection, SizeLimits, SizeScope};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let urls = vec![
            format!("{base}/fixture.mp4"),
            format!("{base}/original.mkv"),
        ];
        let analysis = tools.analyze(urls, &Default::default()).await.unwrap();
        assert_eq!(analysis.items.len(), 2, "{:?}", analysis.warnings);
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = directory.path().join("size-limits.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let source = DownloadOptions {
            size_limits: SizeLimits {
                scope: SizeScope::Source,
                min_kib: None,
                max_kib: Some(512),
            },
            ..options(Mode::Video)
        };
        let output = DownloadOptions {
            container: "original".into(),
            size_limits: SizeLimits {
                scope: SizeScope::Output,
                min_kib: None,
                max_kib: Some(512),
            },
            ..options(Mode::Video)
        };
        queue
            .enqueue(vec![analysis.items[0].clone()], source)
            .unwrap();
        queue
            .enqueue(vec![analysis.items[1].clone()], output)
            .unwrap();
        let tasks = wait_for_finished(&queue).await;
        for (task, scope) in tasks.iter().zip([SizeScope::Source, SizeScope::Output]) {
            assert_eq!(task.status, Status::Limited, "{:?}", task.error);
            assert!(task.output_path.is_none());
            let result = task.size_result.unwrap();
            assert_eq!(result.scope, scope);
            assert_eq!(result.direction, SizeDirection::Above);
            assert_eq!(result.limit_bytes, 512 * 1024);
            assert!(result.bytes > result.limit_bytes);
        }
        let source_staging = crate::engine::staging_dir(&tasks[0]);
        assert!(fs::read_dir(source_staging).unwrap().next().is_none());
        let output_staging = crate::engine::staging_dir(&tasks[1]);
        assert_eq!(tasks[1].media_files.len(), 1);
        let staged_media = output_staging.join(&tasks[1].media_files[0]);
        assert_eq!(
            staged_media.metadata().unwrap().len(),
            tasks[1].size_result.unwrap().bytes
        );
        assert_eq!(queue.archive_info().unwrap().count, 0);
        let staged_bytes = fs::read(&staged_media).unwrap();
        drop(queue);

        let queue = Queue::open(&database, settings.clone(), tools).unwrap();
        assert!(queue
            .snapshot()
            .tasks
            .iter()
            .all(|task| task.status == Status::Limited));
        let mut offline = settings.clone();
        offline.connection.proxy = Some("http://127.0.0.1:1".into());
        queue.save_settings(offline).unwrap();
        queue.action(&tasks[1].id, "retry_limited").unwrap();
        let saved = queue.output_path(&tasks[1].id).unwrap();
        assert_eq!(saved.extension().unwrap(), "mkv");
        assert_eq!(fs::read(&saved).unwrap(), staged_bytes);
        assert!(!output_staging.exists());
        assert_eq!(queue.archive_info().unwrap().count, 1);
        queue.save_settings(settings).unwrap();
        queue.action(&tasks[0].id, "retry_limited").unwrap();
        assert!(wait_for_finished(&queue)
            .await
            .iter()
            .all(|task| task.status == Status::Done));
        assert_eq!(queue.archive_info().unwrap().count, 2);
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and the bundled local original-format fixture"]
fn original_exports_keep_the_container_and_copied_audio_packets() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let names = ["original.mkv", "original.wav", "fixture.mp4"];
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let fetch = |name: &str| client.get(format!("{base}/{name}")).send();
        let reference_video = fetch(names[0])
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let reference_audio = fetch(names[1])
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let reference_muxed = directory.path().join("reference.mp4");
        fs::write(
            &reference_muxed,
            fetch(names[2])
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap(),
        )
        .unwrap();
        let analysis = tools
            .analyze(
                names.iter().map(|name| format!("{base}/{name}")).collect(),
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), names.len(), "{:?}", analysis.warnings);
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = directory.path().join("original.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let video = DownloadOptions {
            container: "original".into(),
            ..options(Mode::Video)
        };
        let audio = DownloadOptions {
            audio_format: "original".into(),
            ..options(Mode::Audio)
        };
        queue
            .enqueue(vec![analysis.items[0].clone()], video)
            .unwrap();
        queue.enqueue(analysis.items[1..].to_vec(), audio).unwrap();
        let tasks = wait_for_finished(&queue).await;
        let paths = tasks
            .iter()
            .map(|task| {
                assert_eq!(task.status, Status::Done, "{:?}", task.error);
                let path = queue.output_path(&task.id).unwrap();
                assert_eq!(
                    task.media_files,
                    vec![path.file_name().unwrap().to_str().unwrap()]
                );
                path
            })
            .collect::<Vec<_>>();
        assert_eq!(paths[0].extension().unwrap(), "mkv");
        assert_eq!(fs::read(&paths[0]).unwrap(), reference_video);
        assert_eq!(paths[1].extension().unwrap(), "wav");
        assert_eq!(fs::read(&paths[1]).unwrap(), reference_audio);
        assert_eq!(paths[2].extension().unwrap(), "m4a");
        let ffmpeg = resources
            .join("tools")
            .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
        let audio_hash = |path: &Path| {
            let output = Command::new(&ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(path)
                .args([
                    "-map", "0:a", "-c", "copy", "-f", "hash", "-hash", "sha256", "-",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        assert_eq!(audio_hash(&paths[2]), audio_hash(&reference_muxed));
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let output = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&paths[2])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "audio");
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        for (task, path) in tasks.iter().zip(paths) {
            assert_eq!(reopened.output_path(&task.id).unwrap(), path);
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn restores_a_failed_link_through_the_updated_site_connection() {
    use crate::connection::{Connection, SiteNetwork, WebsiteSetting};
    use crate::model::MediaItem;
    use std::{collections::BTreeMap, net::TcpListener};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        // The fixture server can forward this name, which is never resolved off-device.
        let failed_url = "http://proxy-media.invalid/proxied-fixture.mp4".to_owned();
        let ready_url = format!("{base}/fixture.mp4");
        let site = crate::connection::login_site(&failed_url).unwrap();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let closed_proxy = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let settings = Settings {
            destination: directory
                .path()
                .join("downloads")
                .to_string_lossy()
                .into_owned(),
            concurrency: 1,
            connection: Connection {
                direct: true,
                site_networks: BTreeMap::from([(
                    site.clone(),
                    SiteNetwork::Proxy { url: closed_proxy },
                )]),
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        let original = tools
            .analyze_links(
                vec![ready_url.clone(), failed_url.clone()],
                None,
                &queue.settings().connection,
                Some(&queue),
            )
            .await
            .unwrap();
        assert_eq!(original.item_positions, [1]);
        assert_eq!(original.result.items[0].url, ready_url);
        let [failure] = original.failures.as_slice() else {
            panic!("expected one failed link")
        };
        assert_eq!(failure.position, 2);
        assert!(failure.network_settings, "{}", failure.message);
        assert!(!failure.login_settings);
        assert!(failure.rate_limited_until.is_none());

        let second_url = "http://proxy-media.invalid/proxied-plan.mp4";
        let failed_items = [failed_url.as_str(), second_url]
            .into_iter()
            .map(|url| MediaItem {
                url: url.into(),
                archive_keys: Vec::new(),
                media_id: None,
                ..original.result.items[0].clone()
            })
            .collect();
        queue
            .enqueue(failed_items, DownloadOptions::default())
            .unwrap();
        let failed = wait_for_finished(&queue).await;
        assert_eq!(failed.len(), 2);
        assert!(failed.iter().all(|task| task.status == Status::Failed));
        let related = queue.website_retry_tasks(&failed[0].id, crate::diagnostics::WebsiteRecovery::Network);
        assert_eq!(related.len(), 1);
        queue
            .save_website_setting(
                &site,
                WebsiteSetting::Network {
                    value: Some(SiteNetwork::Proxy { url: base }),
                },
                failed.iter().map(|task| task.id.clone()).collect(),
            )
            .unwrap();
        let recovered = tools
            .analyze_links(
                vec![failed_url.clone()],
                Some(vec![failure.position]),
                &queue.settings().connection,
                Some(&queue),
            )
            .await
            .unwrap();
        assert!(recovered.failures.is_empty());
        assert_eq!(recovered.item_positions, [2]);
        assert_eq!(recovered.result.items[0].url, failed_url);
        let saved = wait_for_finished(&queue).await;
        assert!(
            saved.iter().all(|task| task.status == Status::Done),
            "{:?}",
            saved.iter().map(|task| &task.error).collect::<Vec<_>>()
        );
        assert_eq!(
            saved.iter().map(|task| &task.id).collect::<Vec<_>>(),
            failed.iter().map(|task| &task.id).collect::<Vec<_>>()
        );
        assert!(saved.iter().all(|task| queue.output_path(&task.id).unwrap().is_file()));
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn native_download_archive_import_export_skip_and_explicit_retry() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let media_url = format!("{base}/fixture.mp4");
        let existing = directory.path().join("external.archive");
        let output = Command::new(tools.yt_dlp_path().unwrap())
            .args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--skip-download",
                "--force-write-archive",
                "--download-archive",
            ])
            .arg(&existing)
            .args(["--", &media_url])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let official = fs::read_to_string(&existing).unwrap();
        assert!(official.starts_with("generic "));
        fs::write(
            &existing,
            format!("\u{feff}{official}{official}invalid-entry\n"),
        )
        .unwrap();

        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = directory.path().join("archive.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        assert!(!queue.archive_info().unwrap().skipping);
        let report = queue.import_archive(&existing).unwrap();
        assert_eq!((report.added, report.invalid, report.info.count), (1, 1, 1));
        assert_eq!(queue.import_archive(&existing).unwrap().added, 0);
        assert!(fs::read_to_string(&existing)
            .unwrap()
            .ends_with("invalid-entry\n"));
        queue.set_archive_skipping(true).unwrap();
        let media = tools
            .analyze(vec![media_url], &Default::default())
            .await
            .unwrap()
            .items;
        let discovery = |queue: &Queue| {
            use crate::queue::library_matches::{MediaKind, Source};
            let item = &media[0];
            serde_json::to_value(
                queue
                    .library_matches(
                        vec![Source {
                            key: item.identity(),
                            media_id: item.media_id.clone(),
                            archive_keys: item.archive_keys.clone(),
                            live: false,
                        }],
                        MediaKind::Video,
                    )
                    .unwrap(),
            )
            .unwrap()
        };
        let archived = discovery(&queue);
        assert_eq!(archived[0]["status"], "archived");
        assert!(archived[0].get("taskId").is_none());
        let original = DownloadOptions {
            container: "original".into(),
            ..options(Mode::Video)
        };
        queue.enqueue(media.clone(), original).unwrap();
        let tasks = wait_for_finished(&queue).await;
        let skipped = &tasks[0];
        assert_eq!(skipped.status, Status::Archived, "{:?}", skipped.error);
        assert!(skipped.output_path.is_none());
        drop(queue);

        let queue = Queue::open(&database, settings, tools.clone()).unwrap();
        assert!(queue.archive_info().unwrap().skipping);
        assert_eq!(queue.snapshot().tasks[0].status, Status::Archived);
        queue.action(&skipped.id, "retry_archived").unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        assert!(queue.output_path(&skipped.id).unwrap().is_file());
        let saved = discovery(&queue);
        assert_eq!(saved[0]["status"], "saved");
        assert_eq!(saved[0]["taskId"], skipped.id);

        let mut clip = options(Mode::Video);
        clip.start = Some(1.0);
        clip.end = Some(2.5);
        queue.enqueue(media, clip).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[1].status, Status::Done, "{:?}", tasks[1].error);
        assert_eq!(queue.archive_info().unwrap().count, 1);

        let other = tools
            .analyze(vec![format!("{base}/page.html")], &Default::default())
            .await
            .unwrap()
            .items;
        queue.enqueue(other, options(Mode::Video)).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[2].status, Status::Done, "{:?}", tasks[2].error);
        let exported = directory.path().join("export.txt");
        let entries = queue.archive_entries().unwrap();
        assert_eq!(entries.len(), 2, "{entries:?}");
        crate::archive::write_export(&exported, &entries).unwrap();
        assert_eq!(
            fs::read_to_string(exported)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            entries
        );
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and the local RSS playlist fixture"]
fn subscription_rules_scan_multiple_pages_and_recheck_without_duplicate_output() {
    use crate::subscriptions::{NewSubscription, SubscriptionRules};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let url = format!("{base}/subscription.xml");
        let database = directory.path().join("subscription.sqlite3");
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let recipe = options(Mode::Video);
        let rules = SubscriptionRules {
            scan_limit: 125,
            include_titles: "访谈，Interview".into(),
            exclude_titles: "预告,trailer".into(),
            min_duration: Some(10),
            max_duration: Some(15),
            published_after: Some("2024-01-01".into()),
            published_before: Some("2024-12-31".into()),
            ..Default::default()
        };
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let id = queue
            .add_subscription(NewSubscription {
                destination: Default::default(),
                name: "测试播客".into(),
                url,
                interval_minutes: 60,
                download_existing: true,
                options: recipe,
                rules: rules.clone(),
            })
            .unwrap();
        queue.check_subscription(id.clone()).await.unwrap();

        let subscriptions = queue.subscriptions();
        assert_eq!(
            subscriptions[0].last_scanned, 125,
            "{:?}",
            subscriptions[0].error
        );
        assert_eq!(
            subscriptions[0].last_filtered, 124,
            "{:?}",
            subscriptions[0].error
        );
        assert_eq!(subscriptions[0].last_added, 1);
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 1);
        let task = &tasks[0];
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        assert!(task.item.url.contains("episode=125"));
        assert_eq!(task.item.published_on.as_deref(), Some("2024-05-20"));
        assert!(task.completed_at.is_some());
        let output = queue.output_path(&task.id).unwrap();
        assert!(output.is_file());
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.subscriptions()[0].rules.scan_limit, 125);
        queue.update_subscription_rules(&id, rules, true).unwrap();
        queue.check_subscription(id).await.unwrap();
        assert_eq!(queue.subscriptions()[0].last_added, 0);
        assert_eq!(queue.snapshot().tasks.len(), 1);
        assert_eq!(queue.snapshot().tasks[0].completed_at, task.completed_at);
        assert_eq!(queue.output_path(&task.id).unwrap(), output);
    });
}

#[cfg(unix)]
#[test]
#[ignore = "requires bundled media tools and tests/media_fixture.py"]
fn subscription_orientation_is_hydrated_previewed_and_applied() {
    use crate::{
        model::{source_subtitles::{Kind, Rule}, video_picture::Orientation},
        queue::SubscriptionPreviewRequest,
        subscriptions::{NewSubscription, SubscriptionRules},
    };
    use std::os::unix::fs::{symlink, PermissionsExt};

    tauri::async_runtime::block_on(async {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let actual = Tools::discover(&resources, root.join("actual-cache"));
        let (ffmpeg, ffprobe) = actual.ffmpeg_tools().unwrap();
        let bundled = root.join("tools");
        let plugins = root.join("plugins");
        let extractors = plugins.join("fixture/yt_dlp_plugins/extractor");
        fs::create_dir(&bundled).unwrap();
        fs::create_dir_all(&extractors).unwrap();
        symlink(ffmpeg, bundled.join("ffmpeg")).unwrap();
        symlink(ffprobe, bundled.join("ffprobe")).unwrap();
        fs::write(
            extractors.join("orientation_fixture.py"),
            r#"
from yt_dlp.extractor.common import InfoExtractor

class QuickDownloadOrientationFixtureIE(InfoExtractor):
    _VALID_URL = r'http://127\.0\.0\.1:\d+/orientation-(?P<id>collection|landscape|portrait|square|undecided|audio)$'

    def _get_subtitles(self, base, name):
        if name == 'undecided':
            self.report_warning('Subtitles are only available when logged in.')
        language = {'portrait': 'zho_TW', 'landscape': 'danmaku', 'square': 'fr'}.get(name)
        return {language: [{'ext': 'srt', 'url': f'{base}/orientation.srt'}]} if language else {}

    def _real_extract(self, url):
        name = self._match_id(url)
        base = url.rsplit('/', 1)[0]
        if name == 'collection':
            return self.playlist_result([
                self.url_result(f'{base}/orientation-{item}', self.ie_key(), item, item, **dimensions)
                for item, dimensions in [
                    ('landscape', {}), ('portrait', {'width': 720, 'height': 1280}),
                    ('square', {'width': 960, 'height': 960}), ('undecided', {}), ('audio', {}),
                ]
            ], name, 'Orientation fixture')
        dimension_pair = {'landscape': (640, 360), 'portrait': (720, 1280), 'square': (960, 960)}.get(name)
        audio_only = name == 'audio'
        track = {'format_id': 'local', 'url': f'{base}/fixture.mp4',
                 'ext': 'm4a' if audio_only else 'mp4',
                 'vcodec': 'none' if audio_only else 'h264', 'acodec': 'aac'}
        if dimension_pair:
            track.update(width=dimension_pair[0], height=dimension_pair[1])
        automatic = {'zho_TW': [{'ext': 'vtt', 'url': f'{base}/orientation.vtt'}]}
        return {'id': name, 'title': name, 'formats': [track], 'live_status': 'not_live',
                'subtitles': self.extract_subtitles(base, name),
                'automatic_captions': automatic if name == 'portrait' and self.get_param('writeautomaticsub') else {}}
"#,
        )
        .unwrap();
        let quote = |path: &Path| format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"));
        let wrapper = bundled.join("yt-dlp");
        fs::write(
            &wrapper,
            format!(
                r#"#!/bin/bash
args=()
for arg in "$@"; do
    if [[ "$arg" == "--no-plugin-dirs" ]]; then
        args+=("--plugin-dirs" {} "--use-extractors" "QuickDownloadOrientationFixture")
    else
        args+=("$arg")
    fi
done
exec {} "${{args[@]}}"
"#,
                quote(&plugins),
                quote(actual.yt_dlp_path().unwrap())
            ),
        )
        .unwrap();
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(root, root.join("cache"));
        let settings = Settings {
            destination: root.join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            folder_by: Default::default(),
            transcription: Default::default(),
        };
        let database = root.join("queue.sqlite3");
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let url = format!("{base}/orientation-collection");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let input = |include_unknown| NewSubscription {
            name: "画面方向测试".into(),
            url: url.clone(),
            interval_minutes: 60,
            download_existing: true,
            options: options(Mode::Video),
            destination: Default::default(),
            rules: SubscriptionRules {
                orientation: Some(Orientation::Landscape),
                include_unknown,
                ..Default::default()
            },
        };
        let preview = |include_unknown| {
            queue.preview_subscription(SubscriptionPreviewRequest::Draft {
                input: Box::new(input(include_unknown)),
            })
        };
        let strict = serde_json::to_value(preview(false).await.unwrap()).unwrap();
        let rows = strict["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 5, "{strict}");
        assert_eq!(rows[0]["action"], "download");
        assert_eq!(rows[0]["orientation"], "landscape");
        assert_eq!(rows[1]["orientation"], "portrait");
        assert_eq!(rows[2]["orientation"], "square");
        for row in &rows[1..] {
            assert_eq!(row["action"], "skipRules", "{row}");
        }
        assert_eq!(rows[3]["reason"], "来源未提供筛选所需的画面方向");
        assert_eq!(rows[4]["reason"], "该条目仅有音频，无法匹配画面方向");

        let permissive = serde_json::to_value(preview(true).await.unwrap()).unwrap();
        assert_eq!(permissive["rows"][3]["action"], "download");
        assert_eq!(permissive["rows"][4]["action"], "skipRules");
        assert!(queue.snapshot().tasks.is_empty());
        let id = queue.add_subscription(input(false)).unwrap();
        queue.check_subscription(id.clone()).await.unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished.len(), 1, "{strict}");
        assert_eq!(
            finished[0].item.video_orientation(),
            Some(Orientation::Landscape)
        );
        assert_eq!(finished[0].status, Status::Done, "{:?}", finished[0].error);

        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(
            queue.subscriptions()[0].rules.orientation,
            Some(Orientation::Landscape)
        );
        let runs = serde_json::to_value(queue.subscription_runs(&id).unwrap()).unwrap();
        let run_id = runs[0]["id"].as_i64().unwrap();
        let decisions =
            serde_json::to_value(queue.subscription_run_rows(&id, run_id).unwrap()).unwrap();
        assert_eq!(&decisions, &strict["rows"]);
        assert!(queue.output_path(&finished[0].id).unwrap().is_file());

        let floor_database = root.join("resolution.sqlite3");
        let floor_queue = Queue::open(&floor_database, queue.settings(), queue.tools.clone()).unwrap();
        let mut floor_input = input(true);
        floor_input.rules.orientation = None;
        floor_input.rules.min_source_resolution = Some(480);
        floor_input.options.selection.min_source_resolution = Some(720);
        floor_input.options.quality = None;
        let floor_preview = serde_json::to_value(
            floor_queue
                .preview_subscription(SubscriptionPreviewRequest::Draft {
                    input: Box::new(floor_input.clone()),
                })
                .await
                .unwrap(),
        )
        .unwrap();
        let rows = floor_preview["rows"].as_array().unwrap();
        assert_eq!(rows[0]["reason"], "已确认的来源视频短边小于 720 像素");
        assert_eq!(rows[1]["action"], "download");
        assert_eq!(rows[1]["sourceShortEdge"], 720);
        assert_eq!(rows[2]["action"], "download");
        assert_eq!(rows[3]["reason"], "无法确认来源视频的分辨率");
        assert_eq!(rows[4]["action"], "skipRules");
        assert!(floor_queue.snapshot().tasks.is_empty());
        let id = floor_queue.add_subscription(floor_input).unwrap();
        floor_queue.check_subscription(id).await.unwrap();
        let finished = wait_for_finished(&floor_queue).await;
        assert_eq!(finished.len(), 2, "{floor_preview}");
        for task in finished {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            assert_eq!(task.options.selection.min_source_resolution, Some(720));
        }
        drop(floor_queue);
        let reopened = Queue::open(&floor_database, queue.settings(), queue.tools.clone()).unwrap();
        assert_eq!(reopened.subscriptions()[0].rules.min_source_resolution, Some(480));
        assert!(reopened.snapshot().tasks.iter().all(|task| {
            task.options.selection.min_source_resolution == Some(720)
        }));

        let caption_queue = Queue::open(
            &root.join("captions.sqlite3"), queue.settings(), queue.tools.clone(),
        ).unwrap();
        let mut caption_input = input(true);
        caption_input.rules.orientation = None;
        caption_input.options.quality = None;
        caption_input.options.selection.source_subtitle_filter = Some(Rule {
            kind: Kind::Manual, language: Some("fr".into()),
        });
        let preview_rule = |input: NewSubscription| {
            caption_queue.preview_subscription(SubscriptionPreviewRequest::Draft {
                input: Box::new(input),
            })
        };
        let inherited = serde_json::to_value(preview_rule(caption_input.clone()).await.unwrap()).unwrap();
        assert_eq!(inherited["rows"][2]["action"], "download", "{inherited}");
        assert_eq!(inherited["rows"][1]["action"], "skipRules", "{inherited}");
        let rule = Rule { kind: Kind::Automatic, language: Some("zh".into()) };
        caption_input.rules.source_subtitle_filter = Some(rule.clone());
        let caption_preview = serde_json::to_value(preview_rule(caption_input.clone()).await.unwrap()).unwrap();
        let rows = caption_preview["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4, "{caption_preview}");
        assert_eq!(rows[1]["action"], "download", "{caption_preview}");
        assert!(rows.iter().enumerate().all(|(index, row)| index == 1 || row["action"] == "skipRules"));
        assert!(caption_preview.to_string().contains("1 项的详细信息未能读取"), "{caption_preview}");
        let id = caption_queue.add_subscription(caption_input).unwrap();
        caption_queue.check_subscription(id).await.unwrap();
        let finished = wait_for_finished(&caption_queue).await;
        assert_eq!(finished.len(), 1, "{caption_preview}");
        let task = &finished[0];
        assert_eq!(task.item.title, "portrait");
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        assert!(matches!(task.options.selection.source_subtitle_filter.as_ref().unwrap().kind, Kind::Automatic));
        assert!(caption_queue.output_path(&task.id).unwrap().is_file());

        let direct_queue = Queue::open(
            &root.join("caption-downloads.sqlite3"), queue.settings(), queue.tools.clone(),
        ).unwrap();
        let connection = direct_queue.settings().connection;
        let items = direct_queue.tools.analyze(
            ["portrait", "landscape", "undecided"].map(|name| format!("{base}/orientation-{name}")).to_vec(),
            &connection,
        ).await.unwrap().items;
        assert_eq!(items.len(), 3);
        let mut recipe = options(Mode::Video);
        recipe.quality = None;
        recipe.selection.source_subtitle_filter = Some(rule);
        let plan = serde_json::to_value(direct_queue.tools.simulate_download_plan(
            items.clone(), recipe.clone(), connection, None,
        ).await.unwrap()).unwrap();
        assert!(plan["rows"][0]["warning"].is_null(), "{plan}");
        assert_eq!(plan["rows"][0]["files"].as_array().unwrap().len(), 1, "{plan}");
        assert_eq!(plan["rows"][1]["filtered"], true, "{plan}");
        assert!(plan["rows"][2]["filtered"].is_null(), "{plan}");
        assert!(plan["rows"][2]["warning"].as_str().unwrap().contains("登录"), "{plan}");
        direct_queue.enqueue(items, recipe).unwrap();
        let finished = wait_for_finished(&direct_queue).await;
        assert_eq!(finished.len(), 3);
        for task in finished {
            let expected = match task.item.title.as_str() {
                "portrait" => Status::Done,
                "landscape" => Status::Filtered,
                "undecided" => Status::Failed,
                title => panic!("unexpected fixture title {title}"),
            };
            assert_eq!(task.status, expected, "{}: {:?}", task.item.title, task.error);
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/transfer_fixture.py server"]
fn transfer_overrides_control_real_rate_and_http_retries() {
    use crate::connection::{Connection, DownloadTransfer, SpeedLimit};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let run = Uuid::new_v4();
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                speed_limit_kib: Some(256),
                ..Connection::default()
            },
        };
        let cases = [
            ("unlimited", Some(SpeedLimit::Unlimited), None, Status::Done),
            (
                "capped",
                Some(SpeedLimit::KibPerSecond(768)),
                None,
                Status::Done,
            ),
            ("inherited", None, None, Status::Done),
            (
                "disabled",
                Some(SpeedLimit::Unlimited),
                Some(0),
                Status::Failed,
            ),
            (
                "recovery",
                Some(SpeedLimit::Unlimited),
                Some(1),
                Status::Done,
            ),
        ];
        let analysis = tools
            .analyze(
                cases
                    .iter()
                    .map(|(case, _, _, _)| format!("{base}/transfer-{case}.html?run={run}"))
                    .collect(),
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), cases.len(), "{:?}", analysis.warnings);
        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        for ((name, speed_limit, retries, expected), item) in cases.into_iter().zip(analysis.items)
        {
            let identity = item.identity();
            let mut download = options(Mode::Video);
            download.transfer = DownloadTransfer {
                speed_limit,
                retries,
                ..Default::default()
            };
            assert_eq!(queue.enqueue(vec![item], download).unwrap().added, 1);
            let task = wait_for_finished(&queue)
                .await
                .into_iter()
                .find(|task| task.item.identity() == identity)
                .unwrap();
            assert_eq!(task.status, expected, "{name}: {:?}", task.error);
            if expected == Status::Done {
                assert!(queue.output_path(&task.id).unwrap().is_file());
            } else {
                let report =
                    serde_json::to_string(&queue.task_diagnostics(&task.id).unwrap()).unwrap();
                assert!(report.contains("HTTP 503"), "{report}");
                assert!(report.contains("yt-dlp · 错误"), "{report}");
                assert!(!report.contains(&base), "{report}");
                assert!(!report.contains(&run.to_string()), "{report}");
            }
        }
        // Read the server's body-write time to exclude yt-dlp startup and muxing work.
        let stats = transfer_fixture_stats(&base, run).await;
        let seconds = |case: &str| {
            stats[case]["seconds"]
                .as_f64()
                .unwrap_or_else(|| panic!("missing transfer duration for {case}: {stats}"))
        };
        assert!(
            seconds("inherited") >= 3.0
                && seconds("inherited") > seconds("capped") + 1.0
                && seconds("capped") > seconds("unlimited") + 0.5,
            "{stats}"
        );
        assert_eq!(stats["disabled"]["attempts"], 1, "{stats}");
        assert_eq!(stats["recovery"]["attempts"], 2, "{stats}");
    });
}

async fn transfer_fixture_stats(base: &str, run: Uuid) -> serde_json::Value {
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .get(format!("{base}/transfer-stats?run={run}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    serde_json::from_str(&response).unwrap()
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/transfer_fixture.py server"]
fn transfer_pacing_waits_and_native_http_reextracts_slow_media() {
    use crate::connection::{Connection, DownloadDelay, DownloadTransfer, SpeedLimit};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let run = Uuid::new_v4();
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 3,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                speed_limit_kib: Some(64),
                ..Default::default()
            },
        };
        let mut paced = options(Mode::Video);
        paced.include_subtitles = true;
        paced.subtitle_format = "vtt".into();
        paced.transfer = DownloadTransfer {
            speed_limit: Some(SpeedLimit::Unlimited),
            extractor_request_delay_seconds: Some(1),
            subtitle_delay_seconds: Some(1),
            download_delay: Some(DownloadDelay {
                min_seconds: 1,
                max_seconds: Some(2),
            }),
            ..Default::default()
        };
        let mut cut = options(Mode::Video);
        cut.start = Some(1.0);
        cut.end = Some(2.0);
        cut.transfer = DownloadTransfer {
            speed_limit: Some(SpeedLimit::Unlimited),
            download_delay: Some(DownloadDelay {
                min_seconds: 1,
                max_seconds: None,
            }),
            ..Default::default()
        };
        let mut recover = options(Mode::Video);
        recover.container = "original".into();
        recover.transfer = DownloadTransfer {
            retries: Some(0),
            throttled_rate_kib: Some(64),
            ..Default::default()
        };
        let cases = [
            ("paced", paced),
            ("paced-cut", cut),
            ("throttled", recover.clone()),
        ];
        let analysis = tools
            .analyze(
                cases
                    .iter()
                    .map(|(case, _)| format!("{base}/transfer-{case}.html?run={run}"))
                    .collect(),
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), cases.len(), "{:?}", analysis.warnings);
        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        let slow = analysis.items[2].clone();
        assert!(queue
            .preview_enqueue(vec![slow.clone()], recover.clone(), None, None)
            .err()
            .is_some_and(|message| message.contains("低速恢复阈值")));
        assert!(queue.enqueue(vec![slow], recover).is_err());
        for ((_, mut download), item) in cases.into_iter().zip(analysis.items) {
            download.transfer.speed_limit = Some(SpeedLimit::Unlimited);
            assert_eq!(queue.enqueue(vec![item], download).unwrap().added, 1);
        }
        let tasks = wait_for_finished(&queue).await;
        for task in &tasks {
            assert_eq!(
                task.status,
                Status::Done,
                "{}: {:?}",
                task.item.url,
                task.error
            );
            assert!(queue.output_path(&task.id).unwrap().is_file());
        }
        let stats = transfer_fixture_stats(&base, run).await;
        let times = |case: &str, event: &str| {
            stats[case][event]
                .as_array()
                .unwrap_or_else(|| panic!("missing {case}/{event}: {stats}"))
                .iter()
                .map(|value| value.as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        let page_time = *times("paced", "pageTimes").last().unwrap();
        let subtitle_time = times("paced", "subtitleTimes")[0];
        let manifest_times = times("paced", "manifestTimes");
        let extraction_time = *manifest_times
            .iter()
            .find(|time| **time >= page_time)
            .unwrap();
        let media_request = manifest_times
            .iter()
            .copied()
            .chain(times("paced", "segmentTimes"))
            .filter(|time| *time >= subtitle_time)
            .reduce(f64::min)
            .unwrap();
        assert!(extraction_time - page_time >= 0.9, "{stats}");
        assert!(subtitle_time - extraction_time >= 0.9, "{stats}");
        assert!(
            (0.9..=2.5).contains(&(media_request - subtitle_time)),
            "{stats}"
        );
        let cut_wait = times("paced-cut", "attemptTimes")[0] - times("paced-cut", "pageTimes")[1];
        assert!(cut_wait >= 0.9, "{stats}");
        let recovery_pages = times("throttled", "pageTimes");
        let recovery_attempts = times("throttled", "attemptTimes");
        assert_eq!(
            recovery_pages.len(),
            3,
            "probe + download + re-extraction: {stats}"
        );
        assert_eq!(recovery_attempts.len(), 2, "{stats}");
        assert!(recovery_pages[2] - recovery_attempts[0] >= 3.0, "{stats}");
        assert!(recovery_attempts[1] >= recovery_pages[2], "{stats}");
        let resume = stats["throttled"]["ranges"][1].as_str().unwrap_or_default();
        let offset = resume
            .strip_prefix("bytes=")
            .and_then(|range| range.split_once('-'))
            .and_then(|(start, _)| start.parse::<u64>().ok());
        assert!(offset.is_some_and(|offset| offset > 0), "{stats}");
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/transfer_fixture.py server"]
fn transfer_resilience_waits_for_retries_and_blocks_incomplete_hls() {
    use crate::connection::{Connection, DownloadTransfer, FragmentPolicy, HlsDownloader, RetryDelay};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let run = Uuid::new_v4();
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Connection {
                direct: true,
                ..Default::default()
            },
        };
        let fragments = DownloadTransfer {
            fragment_retries: Some(1),
            fragment_retry_delay: Some(RetryDelay::Fixed { seconds: 1 }),
            fragment_policy: Some(FragmentPolicy::Skip),
            ..Default::default()
        };
        let chunked = DownloadTransfer {
            http_chunk_size_kib: Some(32),
            file_access_retries: Some(2),
            file_access_retry_delay: Some(RetryDelay::Fixed { seconds: 1 }),
            ..Default::default()
        };
        let cases = [
            (
                "backoff.html",
                DownloadTransfer {
                    retries: Some(2),
                    http_retry_delay: Some(RetryDelay::Exponential {
                        initial_seconds: 1,
                        max_seconds: 4,
                    }),
                    ..Default::default()
                },
                Status::Done,
            ),
            (
                "socket-timeout.html",
                DownloadTransfer {
                    retries: Some(0),
                    socket_timeout_seconds: Some(1),
                    ..Default::default()
                },
                Status::Failed,
            ),
            ("hls-skip.m3u8", fragments.clone(), Status::Done),
            (
                "hls-abort.m3u8",
                DownloadTransfer {
                    fragment_policy: Some(FragmentPolicy::Abort),
                    ..fragments
                },
                Status::Failed,
            ),
            ("chunked.html", chunked.clone(), Status::Done),
            ("chunked-unranged.html", chunked, Status::Done),
        ];
        let analysis = tools
            .analyze(
                cases
                    .iter()
                    .map(|(path, _, _)| format!("{base}/transfer-{path}?run={run}"))
                    .collect(),
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), cases.len(), "{:?}", analysis.warnings);
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut chunked_contents = Vec::new();
        for ((name, transfer, expected), item) in cases.into_iter().zip(analysis.items) {
            let identity = item.identity();
            let mut download = options(Mode::Video);
            download.transfer = transfer;
            assert_eq!(queue.enqueue(vec![item], download).unwrap().added, 1);
            let task = wait_for_finished(&queue)
                .await
                .into_iter()
                .find(|task| task.item.identity() == identity)
                .unwrap();
            assert_eq!(task.status, expected, "{name}: {:?}", task.error);
            assert_eq!(task.skipped_fragments, name == "hls-skip.m3u8", "{name}");
            if expected == Status::Done {
                let output = queue.output_path(&task.id).unwrap();
                assert!(output.is_file());
                if name.starts_with("chunked") {
                    chunked_contents.push(fs::read(output).unwrap());
                    assert_eq!(task.options.transfer.http_chunk_size_kib, Some(32));
                    assert_eq!(task.options.transfer.file_access_retries, Some(2));
                }
            } else {
                assert!(task.output_path.is_none());
                assert!(!crate::engine::published_dir(&task).exists());
            }
            if name == "socket-timeout.html" {
                let error = task.error.as_deref().unwrap_or_default().to_lowercase();
                assert!(
                    error.contains("timed out")
                        || error.contains("timeout")
                        || error.contains("超时"),
                    "{error}"
                );
            }
            if name == "hls-abort.m3u8" {
                let partials = fs::read_dir(crate::engine::staging_dir(&task)).unwrap();
                assert!(
                    partials.filter_map(Result::ok).any(|entry| {
                        entry.path().extension().is_some_and(|ext| ext == "part")
                            && entry.metadata().is_ok_and(|metadata| metadata.len() > 0)
                    }),
                    "download should retain previously received fragments for retry"
                );
            }
        }
        let stats = transfer_fixture_stats(&base, run).await;
        let retry_wait = |value: &serde_json::Value, attempt: usize| {
            let times = value["attemptTimes"].as_array().unwrap();
            times[attempt].as_f64().unwrap() - times[attempt - 1].as_f64().unwrap()
        };
        assert_eq!(stats["backoff"]["attempts"], 3, "{stats}");
        assert!(retry_wait(&stats["backoff"], 1) >= 0.9, "{stats}");
        assert!(retry_wait(&stats["backoff"], 2) >= 1.9, "{stats}");
        assert_eq!(stats["socket-timeout"]["attempts"], 1, "{stats}");
        for route in ["hls-abort", "hls-skip"] {
            assert_eq!(stats[route]["2"]["attempts"], 2, "{stats}");
            assert!(retry_wait(&stats[route]["2"], 1) >= 0.9, "{stats}");
        }
        assert_eq!(stats["hls-skip"]["3"]["attempts"], 1, "{stats}");
        assert!(stats["hls-abort"].get("3").is_none(), "{stats}");
        assert_eq!(chunked_contents.len(), 2);
        assert_eq!(chunked_contents[0], chunked_contents[1]);
        let ranges = stats["chunked"]["ranges"].as_array().unwrap();
        let bounds = ranges
            .iter()
            .map(|range| {
                let (start, end) = range
                    .as_str()
                    .unwrap()
                    .strip_prefix("bytes=")
                    .unwrap()
                    .split_once('-')
                    .unwrap();
                (
                    start.parse::<usize>().unwrap(),
                    end.parse::<usize>().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert!(bounds.len() >= 3, "{stats}");
        assert_eq!(bounds[0].0, 0);
        assert!(
            bounds.windows(2).all(|pair| pair[0].1 + 1 == pair[1].0),
            "{bounds:?}"
        );
        assert!(
            bounds.iter().all(|(start, end)| end - start < 32 * 1024),
            "{bounds:?}"
        );
        assert_eq!(bounds.last().unwrap().1 + 1, chunked_contents[0].len());
        assert!(stats["chunked-unranged"]["ranges"][0]
            .as_str()
            .unwrap()
            .starts_with("bytes=0-"));
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        let tasks = reopened.snapshot().tasks;
        let incomplete: Vec<_> = tasks.iter().filter(|task| task.skipped_fragments).collect();
        assert_eq!(incomplete.len(), 1);
        let incomplete = incomplete[0];
        assert_eq!(incomplete.status, Status::Done);
        assert!(incomplete.item.url.contains("hls-skip.m3u8"));
        let original = reopened.output_path(&incomplete.id).unwrap();
        let bytes = fs::read(&original).unwrap();
        let keys = &incomplete.item.archive_keys;
        assert!(
            !keys.is_empty(),
            "the original media must be eligible for archive matching"
        );
        let prior_entries = reopened.archive_entries().unwrap();
        assert!(
            !keys.iter().any(|key| prior_entries.contains(key)),
            "{prior_entries:?}"
        );

        let mut repair = incomplete.options.clone();
        repair.transfer.fragment_policy = Some(FragmentPolicy::Abort);
        repair.transfer.hls_downloader = Some(HlsDownloader::Native);
        assert_eq!(
            reopened
                .enqueue_items(
                    vec![incomplete.item.clone()],
                    repair,
                    None,
                    None,
                    true,
                    Default::default(),
                )
                .unwrap()
                .added,
            1
        );
        let tasks = wait_for_finished(&reopened).await;
        let repaired = tasks
            .iter()
            .find(|task| {
                task.id != incomplete.id && task.item.identity() == incomplete.item.identity()
            })
            .unwrap();
        assert_eq!(repaired.status, Status::Done, "{:?}", repaired.error);
        assert!(!repaired.skipped_fragments);
        let repaired_path = reopened.output_path(&repaired.id).unwrap();
        assert!(repaired_path.is_file());
        assert_ne!(repaired_path, original);
        assert_eq!(fs::read(original).unwrap(), bytes);
        let entries = reopened.archive_entries().unwrap();
        assert!(keys.iter().any(|key| entries.contains(key)), "{entries:?}");
        assert!(prior_entries.iter().all(|key| entries.contains(key)));
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg and a running tests/media_fixture.py"]
fn scheduled_download_starts_at_its_time_after_reopening() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| directory.path().to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let analysis = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &Default::default())
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), 1, "{:?}", analysis.warnings);
        let peer = tools
            .analyze(
                vec![format!("{base}/playlist-second.mp4")],
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(peer.items.len(), 1, "{:?}", peer.warnings);
        let settings = Settings {
            destination: directory.path().join("default").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let destination = directory.path().join("定时下载");
        fs::create_dir(&destination).unwrap();
        let database = directory.path().join("schedule.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let first_time = crate::subscriptions::now_seconds() + 600;
        queue
            .enqueue_scheduled(
                analysis.items,
                options(Mode::Video),
                Some(&destination),
                first_time,
                false,
            )
            .unwrap();
        assert_eq!(queue.snapshot().tasks[0].status, Status::Waiting);
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.snapshot().tasks[0].scheduled_at, Some(first_time));
        queue.kick();
        let id = queue.snapshot().tasks[0].id.clone();
        queue.enqueue(peer.items, options(Mode::Video)).unwrap();
        let peer_id = queue
            .snapshot()
            .tasks
            .into_iter()
            .find(|task| task.id != id)
            .unwrap()
            .id;
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let tasks = queue.snapshot().tasks;
                let pending = tasks.iter().find(|task| task.id == id).unwrap();
                assert_eq!(pending.status, Status::Waiting);
                let peer = tasks.iter().find(|task| task.id == peer_id).unwrap();
                assert_ne!(peer.status, Status::Failed, "{:?}", peer.error);
                if peer.status == Status::Done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the scheduled task occupied the only download slot");
        assert!(queue.output_path(&peer_id).unwrap().is_file());

        let at = crate::subscriptions::now_seconds() + 5;
        assert!(queue.reschedule(&id, 1).is_err());
        queue.reschedule(&id, at).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let snapshot = queue.snapshot();
        let pending = snapshot.tasks.iter().find(|task| task.id == id).unwrap();
        assert_eq!(pending.status, Status::Waiting);
        assert_eq!(pending.scheduled_at, Some(at));
        assert!(fs::read_dir(&destination).unwrap().next().is_none());
        // Let the queue's own timer wake the worker without polling it through kick.
        let completed = wait_for_finished(&queue).await;
        let task = completed.iter().find(|task| task.id == id).unwrap();
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        assert!(crate::subscriptions::now_seconds() >= at);
        let output = queue.output_path(&task.id).unwrap();
        assert!(output.starts_with(destination) && output.is_file());
    });
}

#[test]
#[ignore = "requires a built QuickDownload executable and the live HTTP fixture"]
fn an_active_live_recording_can_be_saved_while_the_queue_is_paused() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let url = format!("{base}/live.m3u8");
        let analysis = tools.analyze(vec![url], &Default::default()).await.unwrap();
        assert_eq!(analysis.items.len(), 1, "{:?}", analysis.warnings);
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = directory.path().join("test.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut recording = options(Mode::Video);
        recording.record_live = true;
        recording.transfer.hls_downloader = Some(crate::connection::HlsDownloader::Native);
        queue.enqueue(analysis.items, recording).unwrap();

        let task = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let task = queue.snapshot().tasks.remove(0);
                assert_ne!(task.status, Status::Failed, "{:?}", task.error);
                if task.recording_seconds.is_some() {
                    return task;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("FFmpeg did not report recorded media");
        assert_eq!(task.status, Status::Downloading);
        assert!(queue.action(&task.id, "pause").is_err());
        queue.set_paused(true).unwrap();
        assert_eq!(queue.snapshot().tasks[0].status, Status::Downloading);
        queue.action(&task.id, "finish_recording").unwrap();

        let tasks = wait_for_finished(&queue).await;
        let saved = &tasks[0];
        assert_eq!(saved.status, Status::Done, "{:?}", saved.error);
        assert!(saved.recording_seconds.is_some());
        let file = queue.output_path(&task.id).unwrap();
        let probe = Command::new(
            resources
                .join("tools")
                .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX)),
        )
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(&file)
        .output()
        .unwrap();
        assert!(probe.status.success(), "{:?}", probe.stderr);
        let manifest: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        let format = &manifest["format"];
        assert!(format["format_name"].as_str().unwrap().contains("mp4"));
        let duration: f64 = format["duration"].as_str().unwrap().parse().unwrap();
        assert!((1.0..35.0).contains(&duration), "{duration}");
        let streams = manifest["streams"].as_array().unwrap();
        for kind in ["video", "audio"] {
            assert!(streams.iter().any(|stream| stream["codec_type"] == kind));
        }

        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        assert!(reopened.snapshot().paused);
        assert_eq!(reopened.output_path(&task.id).unwrap(), file);
        assert_eq!(
            reopened.snapshot().tasks[0].recording_seconds,
            saved.recording_seconds
        );
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and FFmpeg and the local media fixture"]
fn guided_batch_retry_downloads_after_real_format_failures() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: directory
                .path()
                .join("downloads")
                .to_string_lossy()
                .into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let inputs = tools
            .analyze(
                vec![format!("{base}/page.html"), format!("{base}/fixture.mp4")],
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(inputs.items.len(), 2, "{:?}", inputs.warnings);
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut recipe = options(Mode::Video);
        recipe.advanced.format_selector = Some("999999999".into());
        queue.enqueue(inputs.items, recipe).unwrap();
        let failed = wait_for_finished(&queue).await;
        assert!(failed.iter().all(|task| task.status == Status::Failed));
        let ids = failed
            .iter()
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        queue.set_paused(true).unwrap();
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        let preview =
            serde_json::to_value(queue.preview_guided_retries(ids.clone()).unwrap()).unwrap();
        let rows = preview["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|row| row["changes"] == serde_json::json!(["automaticFormat"])),
            "{preview}"
        );
        let requests = serde_json::from_value(preview["rows"].clone()).unwrap();
        let result = serde_json::to_value(queue.apply_guided_retries(requests).unwrap()).unwrap();
        assert_eq!(result["applied"], 2, "{result}");
        assert!(queue
            .snapshot()
            .tasks
            .iter()
            .all(|task| task.status == Status::Waiting && !ids.contains(&task.id)));
        queue.set_paused(false).unwrap();
        let saved = wait_for_finished(&queue).await;
        for task in saved {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            assert!(queue.output_path(&task.id).unwrap().exists());
        }
    });
}

#[test]
#[ignore = "requires a built QuickDownload executable and the live HTTP fixture"]
fn timed_live_recording_persists_and_does_not_capture_an_expired_replay() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let live = tools
            .analyze(vec![format!("{base}/live.m3u8")], &Default::default())
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(live.live_status.as_deref(), Some("is_live"));
        let mut replay = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &Default::default())
            .await
            .unwrap()
            .items
            .remove(0);
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = directory.path().join("test.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let mut timed = options(Mode::Video);
        timed.live_limit_seconds = Some(9);
        assert!(queue
            .preview_enqueue(vec![replay.clone()], timed.clone(), None, None)
            .is_err());
        replay.live_status = Some("is_upcoming".into());
        let when = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 2;
        queue
            .enqueue_scheduled(vec![live, replay], timed, None, when, false)
            .unwrap();
        let tasks = queue.snapshot().tasks;
        let portable = crate::task_file::TaskRecipe::from(&tasks[0]);
        let (source, options) = portable.into_item_and_options();
        assert_eq!(source.live_status.as_deref(), Some("is_live"));
        assert_eq!(options.live_limit_seconds, Some(9));
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert!(queue.snapshot().paused);
        assert!(queue.snapshot().tasks.iter().all(|task| {
            task.options.live_limit_seconds == Some(9) && task.scheduled_at == Some(when)
        }));
        queue.set_paused(false).unwrap();
        let tasks = tokio::time::timeout(Duration::from_secs(24), wait_for_finished(&queue))
            .await
            .expect("timed recording did not finish");
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        assert_eq!(tasks[1].status, Status::Failed, "{:?}", tasks[1].error);
        assert!(tasks[1]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("已转为回放")));
        assert!(queue.output_path(&tasks[1].id).is_err());
        let recorded = tasks[0].recording_seconds.expect("reported duration");
        assert!((8.5..9.7).contains(&recorded), "{recorded}");
        let probe = Command::new(
            resources
                .join("tools")
                .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX)),
        )
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_type",
            "-of",
            "json",
        ])
        .arg(queue.output_path(&tasks[0].id).unwrap())
        .output()
        .unwrap();
        assert!(probe.status.success(), "{:?}", probe.stderr);
        let manifest: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
        let duration: f64 = manifest["format"]["duration"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((8.5..9.7).contains(&duration), "{duration}");
        let streams = manifest["streams"].as_array().unwrap();
        for kind in ["video", "audio"] {
            assert!(streams.iter().any(|stream| stream["codec_type"] == kind));
        }
    });
}

#[test]
#[ignore = "requires bundled tools and running media and transfer fixtures"]
fn material_pack_audio_uses_the_same_transfer_and_matches_final_video_tracks() {
    use crate::{
        audio_loudness::Target, clips::ClipRange, engine::staging_dir, size_limits::SizeLimits,
    };

    tauri::async_runtime::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let transfer = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, dir.path().join("cache"));
        let settings = Settings {
            destination: dir.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let run = Uuid::new_v4();
        let plain_run = format!("{run}-plain");
        let audio_run = format!("{run}-audio");
        let items = tools
            .analyze(
                vec![
                    format!("{transfer}/transfer-bundle.html?run={plain_run}"),
                    format!("{transfer}/transfer-bundle.html?run={audio_run}"),
                    format!("{base}/dual-audio.mkv"),
                    format!("{base}/page.html"),
                ],
                &settings.connection,
            )
            .await
            .unwrap()
            .items;
        let [baseline, with_audio, dual_audio, clip_item] = items.as_slice() else {
            panic!("expected all four test media");
        };
        let database = dir.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let mut pack = options(Mode::Pack);
        pack.pack_subtitles = false;
        pack.pack_cover = false;
        pack.pack_description = false;
        let mut invalid = pack.clone();
        invalid.pack_video = false;
        invalid.pack_audio = true;
        assert!(invalid.validate().is_err());
        queue.enqueue(vec![baseline.clone()], pack.clone()).unwrap();
        pack.pack_audio = true;
        pack.audio_format = "original".into();
        assert_eq!(
            queue
                .enqueue(vec![with_audio.clone()], pack.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![with_audio.clone()], pack.clone())
                .unwrap()
                .added,
            0
        );
        pack.container = "original".into();
        queue
            .enqueue(vec![dual_audio.clone()], pack.clone())
            .unwrap();
        let mut normalized = pack.clone();
        normalized.audio_loudness = Some(Target::Broadcast);
        assert!(
            normalized.validate().is_err(),
            "original encoding cannot be normalized"
        );
        normalized.audio_format = "flac".into();
        let planned = tools
            .simulate_download_plan(
                vec![dual_audio.clone()],
                normalized.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let planned = serde_json::to_value(planned).unwrap();
        assert!(
            planned["rows"][0]["processing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|step| step == "normalizeAudio"),
            "{planned}"
        );
        pack.container = "mp4".into();
        pack.audio_format = "wav".into();
        pack.edit_compatible_mp4 = true;
        pack.clips = vec![
            ClipRange {
                start: 4.0,
                end: 6.0,
            },
            ClipRange {
                start: 1.0,
                end: 2.0,
            },
        ];
        pack.size_limits = SizeLimits {
            max_kib: Some(1),
            ..Default::default()
        };
        queue.enqueue(vec![clip_item.clone()], pack).unwrap();
        let mut regular_flac = normalized.clone();
        regular_flac.audio_loudness = None;
        assert_eq!(
            queue
                .enqueue(vec![dual_audio.clone()], regular_flac)
                .unwrap()
                .added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![dual_audio.clone()], normalized.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![dual_audio.clone()], normalized)
                .unwrap()
                .added,
            0
        );

        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 6);
        for task in &tasks[..3] {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
        }
        assert!(tasks[0].audio_files.is_empty());
        assert_eq!(tasks[1].audio_files.len(), 1);
        assert_eq!(tasks[2].audio_files.len(), 2);
        let clips = &tasks[3];
        assert_eq!(clips.status, Status::Limited, "{:?}", clips.error);
        assert_eq!(clips.media_files.len(), 2);
        assert_eq!(clips.audio_files.len(), 2);
        let stage = staging_dir(clips);
        let bytes: u64 = clips
            .media_files
            .iter()
            .chain(&clips.audio_files)
            .map(|name| fs::metadata(stage.join(name)).unwrap().len())
            .sum();
        assert_eq!(clips.size_result.unwrap().bytes, bytes);

        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut counts = Vec::new();
        for run in [&plain_run, &audio_run] {
            let response = http
                .get(format!("{transfer}/transfer-stats?run={run}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let response: serde_json::Value = serde_json::from_slice(&response).unwrap();
            counts.push(response["bundle"]["attempts"].as_u64().unwrap());
        }
        assert!(counts[0] > 0);
        assert_eq!(
            counts[0], counts[1],
            "enabling audio must not fetch the video again"
        );

        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        queue.action(&clips.id, "retry_limited").unwrap();
        let tasks = queue.snapshot().tasks;
        let ffmpeg = resources
            .join("tools")
            .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
        let hash_audio = |path: &Path, index: usize, codec: &str| {
            let result = Command::new(&ffmpeg)
                .args(["-hide_banner", "-nostdin", "-v", "error", "-i"])
                .arg(path)
                .args([
                    "-map",
                    &format!("0:a:{index}"),
                    "-c:a",
                    codec,
                    "-f",
                    "hash",
                    "-hash",
                    "sha256",
                    "-",
                ])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        };
        let dual_audio = &tasks[2];
        let output = queue.output_path(&dual_audio.id).unwrap();
        let video = output.join(&dual_audio.media_files[0]);
        for (index, audio) in dual_audio.audio_files.iter().enumerate() {
            assert_eq!(
                hash_audio(&video, index, "copy"),
                hash_audio(&output.join(audio), 0, "copy")
            );
        }
        let normalized = &tasks[5];
        assert_eq!(normalized.status, Status::Done, "{:?}", normalized.error);
        assert!(matches!(
            normalized.options.audio_loudness,
            Some(Target::Broadcast)
        ));
        let normalized_folder = queue.output_path(&normalized.id).unwrap();
        let normalized_video = normalized_folder.join(&normalized.media_files[0]);
        assert_eq!(normalized.audio_files.len(), 2);
        for (index, audio) in normalized.audio_files.iter().enumerate() {
            assert_eq!(
                hash_audio(&video, index, "copy"),
                hash_audio(&normalized_video, index, "copy")
            );
            let audio = normalized_folder.join(audio);
            let report = Command::new(&ffmpeg)
                .args(["-nostdin", "-hide_banner", "-nostats", "-i"])
                .arg(&audio)
                .args(["-af", "loudnorm=print_format=json", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(report.status.success());
            let log = String::from_utf8_lossy(&report.stderr);
            let tail = log.rsplit_once('{').unwrap().1.split_once('}').unwrap().0;
            let metrics: serde_json::Value = serde_json::from_str(&format!("{{{tail}}}")).unwrap();
            let lufs = metrics["input_i"].as_str().unwrap().parse::<f64>().unwrap();
            let peak = metrics["input_tp"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!(
                (lufs + 23.0).abs() <= 0.65 && peak <= -1.9,
                "{audio:?}: {lufs}, {peak}"
            );
        }
        let clips = &tasks[3];
        assert_eq!(clips.status, Status::Done);
        let output = queue.output_path(&clips.id).unwrap();
        for (video, audio) in clips.media_files.iter().zip(&clips.audio_files) {
            assert!(audio.ends_with(".wav"));
            assert_eq!(
                hash_audio(&output.join(video), 0, "pcm_s16le"),
                hash_audio(&output.join(audio), 0, "pcm_s16le")
            );
        }
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(clips).unwrap()).unwrap();
        let files = inventory["files"].as_array().unwrap();
        assert_eq!(
            files
                .iter()
                .filter(|file| file["kind"] == "audio" && file["primary"] == true)
                .count(),
            2
        );
        assert_eq!(
            files
                .iter()
                .filter(|file| file["kind"] == "video" && file["primary"] == true)
                .count(),
            2
        );
        assert!(!output.join(crate::pack_audio::JOURNAL).exists());
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn simulation_names_subtitles_thumbnails_and_metadata_like_the_finished_files() {
    use crate::{
        advanced::{FilenameStyle, ThumbnailFormat, ThumbnailSelection},
        clips::ClipRange,
    };
    use std::collections::BTreeSet;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let output = root.path().join("downloads");
        fs::create_dir(&output).unwrap();
        let settings = Settings {
            destination: output.to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let inspected = tools
            .analyze(
                vec![
                    format!("{base}/page.html"),
                    format!("{base}/page-subtitle-formats.html"),
                    format!("{base}/fixture.mp4"),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        let [page, multilingual, direct] = inspected.items.as_slice() else {
            panic!("{:?}", inspected.warnings)
        };
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();

        let mut pack = options(Mode::Pack);
        pack.pack_video = false;
        pack.subtitle_language = Some("@manual".into());
        pack.advanced.thumbnail_selection = Some(ThumbnailSelection::Best);
        pack.advanced.thumbnail_format = Some(ThumbnailFormat::Png);
        pack.advanced.write_info_json = true;
        pack.advanced.write_link = true;
        pack.advanced.filename_style = Some(FilenameStyle::Custom);
        pack.advanced.filename_template = Some("素材 · {id}".into());
        let mut original = options(Mode::Subs);
        original.subtitle_language = Some("@manual".into());
        original.subtitle_format = "original".into();
        original.subtitle_source_formats = vec!["ass".into(), "vtt".into()];
        let mut clips = options(Mode::Video);
        clips.include_subtitles = true;
        clips.subtitle_format = "txt".into();
        clips.subtitle_language = Some("en".into());
        clips.clips = vec![
            ClipRange {
                start: 1.0,
                end: 2.0,
            },
            ClipRange {
                start: 4.0,
                end: 5.0,
            },
        ];
        let mut cover_only = options(Mode::Pack);
        cover_only.pack_video = false;
        cover_only.pack_description = false;
        cover_only.pack_subtitles = false;
        let preview = |item: &crate::model::MediaItem, recipe: &DownloadOptions| {
            let settings = settings.connection.clone();
            let tools = tools.clone();
            let item = item.clone();
            let recipe = recipe.clone();
            async move {
                let result = tools
                    .simulate_download_plan(vec![item], recipe, settings, None)
                    .await
                    .unwrap();
                serde_json::to_value(result).unwrap()["rows"][0].clone()
            }
        };
        let missing = preview(direct, &cover_only).await;
        assert!(missing.get("sidecars").is_none(), "{missing}");
        assert!(missing["warning"].as_str().unwrap().contains("封面"));
        let mut expected = Vec::new();
        for (source, recipe, count) in [
            (page, pack, 6),
            (multilingual, original, 3),
            (page, clips, 2),
        ] {
            let row = preview(source, &recipe).await;
            let names = row["sidecars"]
                .as_array()
                .unwrap_or_else(|| panic!("{row}"))
                .iter()
                .map(|file| file["name"].as_str().unwrap().to_owned())
                .collect::<BTreeSet<_>>();
            assert_eq!(names.len(), count, "{row}");
            assert!(!row["sidecars"].to_string().contains("127.0.0.1"), "{row}");
            if count == 6 {
                assert!(
                    names.iter().all(|name| name.starts_with("素材 · page-1")),
                    "{row}"
                );
                assert!(names.iter().any(|name| name.ends_with(".info.json")));
                assert!(names.iter().any(|name| name.ends_with(".png")));
            }
            if count == 3 {
                for suffix in [".en.ass", ".fr.vtt", ".de.srt"] {
                    assert!(names.iter().any(|name| name.ends_with(suffix)), "{row}");
                }
            }
            if count == 2 {
                assert!(
                    names.iter().any(|name| name.ends_with("-片段001.en.txt")),
                    "{row}"
                );
                assert!(
                    names.iter().any(|name| name.ends_with("-片段002.en.txt")),
                    "{row}"
                );
                assert!(row["warning"]
                    .as_str()
                    .unwrap()
                    .contains("片段范围内有字幕"));
            }
            expected.push(names);
            assert_eq!(
                queue.enqueue(vec![source.clone()], recipe).unwrap().added,
                1
            );
        }
        assert!(fs::read_dir(&output).unwrap().next().is_none());
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), expected.len());
        for (task, mut expected) in tasks.iter().zip(expected) {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            if task.options.has_clips() {
                // The fixture has no cues after the first two seconds.
                expected.retain(|name| !name.ends_with("-片段002.en.txt"));
            }
            let outcome = crate::engine::published_dir(task);
            let actual = fs::read_dir(outcome)
                .unwrap()
                .map(|file| file.unwrap().file_name().into_string().unwrap())
                .filter(|name| !name.ends_with(".mp4"))
                .collect::<BTreeSet<_>>();
            assert_eq!(actual, expected, "{}", task.item.title);
        }
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn portable_source_shortcuts_match_the_download_plan_and_open_the_original_source() {
    use crate::advanced::FilenameStyle;
    use crate::advanced::SourceLinkFormat::{Desktop, Url, Webloc};
    use crate::playlist::PlaylistRange;
    use std::collections::BTreeSet;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let page_source = format!("{base}/page.html?a=1&b=%2B");
        let analyzed = tools
            .analyze(vec![page_source.clone()], &settings.connection)
            .await
            .unwrap();
        let [page] = analyzed.items.as_slice() else {
            panic!("{:?}", analyzed.warnings)
        };
        assert_eq!(page.url, page_source);
        let playlist = tools
            .analyze_playlist_page(
                &format!("{base}/shortcut-playlist.xml"),
                PlaylistRange::new(1, 2).unwrap(),
                &settings.connection,
            )
            .await
            .unwrap()
            .result
            .items;
        assert_eq!(
            playlist
                .iter()
                .map(|item| item.url.as_str())
                .collect::<Vec<_>>(),
            [
                format!("{base}/playlist-first.mp4?a=1&b=%2b"),
                format!("{base}/playlist-second.mp4?a=1&amp;literal=%25"),
            ]
        );
        assert!(playlist.iter().all(|item| item.playlist_title.is_some()));
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let mut recipe = options(Mode::Pack);
        recipe.pack_cover = false;
        recipe.pack_description = false;
        recipe.pack_subtitles = false;
        recipe.advanced.write_link = true;
        recipe.advanced.filename_style = Some(FilenameStyle::Custom);
        recipe.advanced.filename_template = Some("{playlist}-{index}-{title}".into());
        let mut expected = std::collections::BTreeMap::new();
        for (sources, with_video, formats) in [
            (vec![page.clone()], true, vec![Url, Webloc, Desktop]),
            (playlist, false, vec![Url, Webloc]),
        ] {
            recipe.pack_video = with_video;
            recipe.advanced.link_formats = formats.iter().copied().collect();
            let plan = tools
                .simulate_download_plan(
                    sources.clone(),
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let rows = plan["rows"].as_array().unwrap();
            assert_eq!(rows.len(), sources.len(), "{plan}");
            for (source, row) in sources.iter().zip(rows) {
                let sidecars = row["sidecars"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{row}"));
                assert_eq!(sidecars.len(), formats.len(), "{row}");
                let names = sidecars
                    .iter()
                    .map(|item| {
                        assert_eq!(item["kind"], "link", "{row}");
                        item["name"].as_str().unwrap().to_owned()
                    })
                    .collect::<BTreeSet<_>>();
                for format in &formats {
                    assert!(
                        names
                            .iter()
                            .any(|name| name.ends_with(&format!(".{}", format.extension()))),
                        "{names:?}"
                    );
                }
                expected.insert(source.url.clone(), names);
            }
            let count = sources.len();
            assert_eq!(queue.enqueue(sources, recipe.clone()).unwrap().added, count);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), expected.len());
        for task in &tasks {
            let expected = expected.remove(&task.item.url).unwrap();
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let directory = crate::engine::published_dir(task);
            let files = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<BTreeSet<_>>();
            let outputs = expected.len() + usize::from(task.options.pack_video);
            assert_eq!(files.len(), outputs, "{files:?}");
            assert!(expected.is_subset(&files), "{files:?}");
            let mut shortcuts = Vec::new();
            for name in expected {
                let path = directory.join(&name);
                if name.ends_with(".webloc") {
                    let plist = plist::Value::from_file(&path).unwrap();
                    assert_eq!(
                        plist
                            .as_dictionary()
                            .and_then(|dict| dict.get("URL"))
                            .and_then(plist::Value::as_string),
                        Some(task.item.url.as_str())
                    );
                    #[cfg(target_os = "macos")]
                    assert!(Command::new("/usr/bin/plutil")
                        .arg("-lint")
                        .arg(&path)
                        .status()
                        .unwrap()
                        .success());
                }
                shortcuts.push(path);
            }
            let imported = crate::batch_import::read_imports(&shortcuts).unwrap();
            assert_eq!(imported.links.urls, [task.item.url.as_str()]);
            assert_eq!(imported.links.duplicates + 1, shortcuts.len());
            assert_eq!(imported.links.invalid, 0);
        }
    });
}

#[test]
#[ignore = "requires bundled tools and tests/media_fixture.py"]
fn source_subtitle_format_preferences_match_the_preview_and_saved_bytes() {
    tauri::async_runtime::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, dir.path().join("cache"));
        let settings = Settings {
            destination: dir.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let inspected = tools
            .analyze(
                vec![format!("{base}/page-subtitle-formats.html")],
                &settings.connection,
            )
            .await
            .unwrap();
        let item = &inspected.items[0];
        let formats = |language: &str| {
            &item
                .subtitles
                .iter()
                .find(|track| track.id == language)
                .unwrap()
                .formats
        };
        assert_eq!(formats("en"), &["ass", "srt", "vtt"]);
        assert_eq!(formats("fr"), &["vtt"]);
        assert_eq!(formats("de"), &["srt"]);

        let queue = Queue::open(
            &dir.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let mut original = options(Mode::Subs);
        original.subtitle_format = "original".into();
        original.subtitle_language = Some("@manual".into());
        original.subtitle_source_formats = vec![" ASS ".into(), "VTT".into()];
        let mut vtt_first = original.clone();
        vtt_first.subtitle_source_formats.reverse();
        let mut video = original.clone();
        video.mode = Mode::Video;
        video.include_subtitles = true;
        let mut pack = original.clone();
        pack.mode = Mode::Pack;
        pack.pack_video = false;
        pack.pack_cover = false;
        pack.pack_description = false;
        pack.subtitle_language = Some("en".into());
        pack.subtitle_source_formats = vec!["ttml".into(), "srt".into()];

        for (recipe, expected) in [
            (&original, &["ass", "vtt", "srt"][..]),
            (&vtt_first, &["vtt", "srt"]),
            (&video, &["ass", "vtt", "srt"]),
            (&pack, &["srt"]),
        ] {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let row = &serde_json::to_value(plan).unwrap()["rows"][0];
            assert_eq!(row["subtitleFormats"], serde_json::json!(expected), "{row}");
            assert_eq!(
                row["files"].as_array().unwrap().len(),
                usize::from(recipe.wants_video()),
                "{row}"
            );
            if !recipe.wants_video() {
                assert_eq!(row["formatIds"], serde_json::json!([]));
                assert!(row["sourceBytes"].is_null());
            }
            assert_eq!(
                queue
                    .enqueue(vec![item.clone()], recipe.clone())
                    .unwrap()
                    .added,
                1
            );
        }
        original.subtitle_source_formats = vec!["ass".into(), "vtt".into()];
        assert_eq!(
            queue.enqueue(vec![item.clone()], original).unwrap().added,
            0
        );
        assert!(!Path::new(&settings.destination).exists());
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 4);
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for (index, task) in tasks.iter().enumerate() {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let output = queue.output_path(&task.id).unwrap();
            let folder = if output.is_dir() {
                &output
            } else {
                output.parent().unwrap()
            };
            let mut wanted = match index {
                0 | 2 => vec![(".en.ass", "fixture-native.ass")],
                1 => vec![(".en.vtt", "fixture.vtt")],
                _ => vec![(".en.srt", "fixture-native.srt")],
            };
            if index != 3 {
                wanted.extend([(".fr.vtt", "fixture-fr.vtt"), (".de.srt", "fixture-de.srt")]);
            }
            assert_eq!(task.subtitle_files.len(), wanted.len());
            for (suffix, source) in wanted {
                let name = task
                    .subtitle_files
                    .iter()
                    .find(|name| name.ends_with(suffix))
                    .unwrap();
                let expected = http
                    .get(format!("{base}/{source}"))
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap();
                assert_eq!(fs::read(folder.join(name)).unwrap(), expected.as_ref());
            }
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn original_and_expanded_subtitle_outputs_match_native_files_and_clip_timing() {
    use crate::clips::ClipRange;

    tauri::async_runtime::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, dir.path().join("cache"));
        let settings = Settings {
            destination: dir.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/page-native.html")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let database = dir.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut original = options(Mode::Subs);
        original.subtitle_format = "original".into();
        original.subtitle_language = Some("@manual".into());
        original.advanced.write_info_json = true;
        queue.enqueue(vec![item.clone()], original).unwrap();

        let mut lrc = options(Mode::Subs);
        lrc.subtitle_format = "lrc".into();
        lrc.subtitle_language = Some("en".into());
        queue.enqueue(vec![item.clone()], lrc).unwrap();

        let mut mkv = options(Mode::Video);
        mkv.include_subtitles = true;
        mkv.container = "mkv".into();
        mkv.subtitle_format = "ass".into();
        mkv.subtitle_language = Some("en".into());
        mkv.advanced.embed_subtitles = true;
        queue.enqueue(vec![item.clone()], mkv.clone()).unwrap();

        let mut clip = mkv;
        clip.container = "mp4".into();
        clip.advanced.embed_subtitles = false;
        clip.clips = vec![ClipRange {
            start: 3.0,
            end: 5.0,
        }];
        queue.enqueue(vec![item.clone()], clip.clone()).unwrap();
        clip.subtitle_format = "lrc".into();
        queue.enqueue(vec![item.clone()], clip.clone()).unwrap();
        clip.subtitle_format = "original".into();
        assert!(queue.enqueue(vec![item.clone()], clip).is_err());

        let mut pack = options(Mode::Pack);
        pack.pack_video = false;
        pack.pack_cover = false;
        pack.pack_description = false;
        pack.subtitle_format = "original".into();
        pack.subtitle_language = Some("fr".into());
        queue.enqueue(vec![item], pack).unwrap();

        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 6);
        for task in &tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
        }
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        let tasks = queue.snapshot().tasks;
        let native = &tasks[0];
        let outputs = queue.output_path(&native.id).unwrap();
        assert!(outputs.is_dir());
        assert_eq!(native.subtitle_files.len(), 2);
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for (suffix, source) in [
            (".en.ass", "fixture-native.ass"),
            (".fr.vtt", "fixture-fr.vtt"),
        ] {
            let name = native
                .subtitle_files
                .iter()
                .find(|name| name.ends_with(suffix))
                .unwrap();
            let expected = http
                .get(format!("{base}/{source}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            assert_eq!(fs::read(outputs.join(name)).unwrap(), expected.as_ref());
        }
        let inventory =
            serde_json::to_value(crate::output_inventory::inventory(native).unwrap()).unwrap();
        let files = inventory["files"].as_array().unwrap();
        assert_eq!(
            files
                .iter()
                .filter(|file| file["kind"] == "subtitle" && file["primary"] == true)
                .count(),
            2
        );
        assert!(files.iter().any(|file| file["kind"] == "details"));
        let whole_lrc = fs::read_to_string(queue.output_path(&tasks[1].id).unwrap()).unwrap();
        assert!(
            whole_lrc
                .lines()
                .any(|line| line.starts_with("[00:01.50]")
                    && line.contains("Styled cue, with commas.")),
            "{whole_lrc}"
        );
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let mkv = queue.output_path(&tasks[2].id).unwrap();
        let embedded = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-select_streams",
                "s",
                "-show_entries",
                "stream=codec_name",
                "-of",
                "csv=p=0",
            ])
            .arg(mkv)
            .output()
            .unwrap();
        assert!(embedded.status.success());
        assert_eq!(String::from_utf8_lossy(&embedded.stdout).trim(), "ass");
        for (index, format, timestamp) in [
            (3, "ass", "0:00:00.00,0:00:02.00"),
            (4, "lrc", "[00:00.00]"),
        ] {
            let output = queue.output_path(&tasks[index].id).unwrap();
            let subtitles = fs::read_dir(output.parent().unwrap())
                .unwrap()
                .flatten()
                .map(|file| file.path())
                .find(|path| path.extension().is_some_and(|ext| ext == format))
                .unwrap();
            let text = fs::read_to_string(subtitles).unwrap();
            assert!(
                text.contains(timestamp) && text.contains("Styled cue, with commas."),
                "{text}"
            );
            assert!(!text.contains("Outside the clip"), "{text}");
            if format == "ass" {
                assert!(
                    text.contains("[V4+ Styles]") && text.contains("{\\i1}"),
                    "{text}"
                );
            }
        }
        assert_eq!(tasks[5].subtitle_files.len(), 1);
        assert!(tasks[5].subtitle_files[0].ends_with(".fr.vtt"));
        assert!(queue
            .output_path(&tasks[5].id)
            .unwrap()
            .join(&tasks[5].subtitle_files[0])
            .is_file());
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn subtitle_language_priorities_match_preview_download_and_strict_skips() {
    use crate::model::{
        audio_preference::Fallback,
        subtitle_preference::{Mode as SubtitleMode, SubtitlePreference},
    };

    tauri::async_runtime::block_on(async {
        let base = std::env::var("QD_TEST_BASE_URL").expect("QD_TEST_BASE_URL");
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: crate::model::FolderBy::Flat,
        };
        let analysis = tools
            .analyze(
                vec![format!("{base}/page.html"), format!("{base}/master.m3u8")],
                &settings.connection,
            )
            .await
            .unwrap();
        let [bilingual, english] = analysis.items.as_slice() else {
            panic!("expected two fixture sources");
        };
        let mut recipe = options(Mode::Subs);
        recipe.subtitle_format = "original".into();
        recipe.subtitle_preference = Some(SubtitlePreference {
            languages: vec!["fra".into(), "en".into()],
            fallback: Fallback::Required,
            mode: Default::default(),
            manual_only: true,
        });
        let checked = |recipe: DownloadOptions, items| {
            let settings = settings.clone();
            let tools = tools.clone();
            async move {
                serde_json::to_value(
                    tools
                        .simulate_download_plan(items, recipe, settings.connection, None)
                        .await
                        .unwrap(),
                )
                .unwrap()
            }
        };
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        let both = vec![bilingual.clone(), english.clone()];
        let plan = checked(recipe.clone(), both.clone()).await;
        for (index, language) in ["fr", "en"].into_iter().enumerate() {
            let files = plan["rows"][index]["sidecars"].as_array().unwrap();
            assert_eq!(files.len(), 1, "{plan}");
            assert_eq!(files[0]["language"], language, "{plan}");
        }
        assert_eq!(queue.enqueue(both, recipe.clone()).unwrap().added, 2);

        // The list did not know the track inventory before queuing this entry.
        let mut unresolved = english.clone();
        unresolved.is_flat = true;
        unresolved.subtitles.clear();
        recipe.subtitle_preference.as_mut().unwrap().languages = vec!["ja".into()];
        let skipped = checked(recipe.clone(), vec![unresolved.clone()]).await;
        assert_eq!(skipped["rows"][0]["filtered"], true, "{skipped}");
        assert_eq!(
            queue
                .enqueue(vec![unresolved], recipe.clone())
                .unwrap()
                .added,
            1
        );

        let mut with_video = recipe.clone();
        with_video.mode = Mode::Video;
        with_video.include_subtitles = true;
        let plan = checked(with_video.clone(), vec![bilingual.clone()]).await;
        assert!(
            plan["rows"][0]["sidecars"]
                .as_array()
                .is_none_or(Vec::is_empty),
            "{plan}"
        );
        assert!(
            plan["rows"][0]["warning"]
                .as_str()
                .unwrap()
                .contains("未匹配字幕语种"),
            "{plan}"
        );
        assert_eq!(
            queue
                .enqueue(vec![bilingual.clone()], with_video)
                .unwrap()
                .added,
            1
        );

        let tasks = wait_for_finished(&queue).await;
        for (index, language) in ["fr", "en"].into_iter().enumerate() {
            assert_eq!(
                tasks[index].status,
                Status::Done,
                "{:?}",
                tasks[index].error
            );
            let output = queue.output_path(&tasks[index].id).unwrap();
            assert!(output
                .to_string_lossy()
                .ends_with(&format!(".{language}.vtt")));
            assert!(fs::read_to_string(output).unwrap().starts_with("WEBVTT"));
        }
        assert_eq!(tasks[2].status, Status::Filtered);
        assert!(tasks[2].output_path.is_none());
        assert_eq!(tasks[3].status, Status::Done, "{:?}", tasks[3].error);
        assert!(tasks[3].output_path.as_deref().unwrap().ends_with(".mp4"));
        assert!(tasks[3].subtitle_files.is_empty());

        let mut multiple = recipe;
        let preference = multiple.subtitle_preference.as_mut().unwrap();
        preference.languages = vec!["fr".into(), "en".into()];
        preference.mode = SubtitleMode::Each;
        let both = vec![bilingual.clone(), english.clone()];
        let plan = checked(multiple.clone(), both.clone()).await;
        let planned_languages = |row: &serde_json::Value| {
            row["sidecars"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["language"].as_str().unwrap().to_owned())
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(
            planned_languages(&plan["rows"][0]),
            ["en".to_owned(), "fr".to_owned()].into()
        );
        assert_eq!(
            planned_languages(&plan["rows"][1]),
            ["en".to_owned()].into()
        );
        assert_eq!(
            queue.enqueue(both.clone(), multiple.clone()).unwrap().added,
            2
        );

        multiple.subtitle_preference.as_mut().unwrap().mode = SubtitleMode::RequireAll;
        let plan = checked(multiple.clone(), both.clone()).await;
        assert_eq!(
            planned_languages(&plan["rows"][0]),
            ["en".to_owned(), "fr".to_owned()].into()
        );
        assert_eq!(plan["rows"][1]["filtered"], true, "{plan}");
        assert_eq!(queue.enqueue(both, multiple.clone()).unwrap().added, 2);
        multiple.mode = Mode::Video;
        multiple.container = "mkv".into();
        multiple.subtitle_format = "srt".into();
        multiple.advanced.embed_subtitles = true;
        assert_eq!(
            queue
                .enqueue(vec![bilingual.clone(), english.clone()], multiple)
                .unwrap()
                .added,
            2
        );

        let tasks = wait_for_finished(&queue).await;
        for (index, count) in [(4, 2), (5, 1), (6, 2)] {
            assert_eq!(
                tasks[index].status,
                Status::Done,
                "{:?}",
                tasks[index].error
            );
            assert_eq!(tasks[index].subtitle_files.len(), count);
            assert!(tasks[index]
                .subtitle_files
                .iter()
                .all(|name| crate::engine::published_dir(&tasks[index])
                    .join(name)
                    .is_file()));
        }
        assert_eq!(tasks[7].status, Status::Filtered);
        for (index, count) in [(8, 2), (9, 0)] {
            assert_eq!(
                tasks[index].status,
                Status::Done,
                "{:?}",
                tasks[index].error
            );
            let path = queue.output_path(&tasks[index].id).unwrap();
            let ffprobe = tools.ffprobe_path().unwrap();
            let media = crate::history_merge::inspect_output(&path, ffprobe)
                .await
                .unwrap();
            assert_eq!(
                media
                    .tracks
                    .iter()
                    .filter(|track| track.kind == "subtitle")
                    .count(),
                count
            );
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn real_multilingual_subtitles_and_embedding() {
    tauri::async_runtime::block_on(async {
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let dir = FixtureDirectory(
            std::env::temp_dir().join(format!("quickdownload-subtitles-{}", Uuid::new_v4())),
        );
        fs::create_dir(&dir.0).unwrap();
        let resources =
            std::env::var_os("QD_TEST_RESOURCES").map_or_else(|| dir.0.clone(), PathBuf::from);
        let tools = Tools::discover(&resources, dir.0.join("cache"));
        let settings = Settings {
            destination: dir.0.join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection::default(),
            transcription: crate::transcription::TranscriptionSettings::default(),
            folder_by: crate::model::FolderBy::Flat,
        };
        let analysis = tools
            .analyze(
                vec![format!("{base}/page.html"), format!("{base}/master.m3u8")],
                &settings.connection,
            )
            .await
            .unwrap();
        let [two_languages, english_only] = analysis.items.as_slice() else {
            panic!("expected two fixture sources")
        };
        let queue = Queue::open(&dir.0.join("queue.sqlite3"), settings, tools).unwrap();
        let mut subtitles = options(Mode::Subs);
        subtitles.subtitle_tracks = ["en", "fr"]
            .into_iter()
            .map(|id| SubtitleChoice {
                id: id.into(),
                automatic: false,
            })
            .collect();
        subtitles.subtitle_format = "txt".into();
        queue
            .enqueue(
                vec![two_languages.clone(), english_only.clone()],
                subtitles.clone(),
            )
            .unwrap();
        let mut video = options(Mode::Video);
        video.subtitle_tracks = subtitles.subtitle_tracks;
        video.advanced.embed_subtitles = true;
        queue
            .enqueue(vec![two_languages.clone()], video.clone())
            .unwrap();
        video.include_subtitles = true;
        queue.enqueue(vec![two_languages.clone()], video).unwrap();

        let results = wait_for_finished(&queue).await;
        assert_eq!(results.len(), 4);
        let outputs: Vec<_> = results
            .iter()
            .map(|task| {
                assert_eq!(task.status, Status::Done, "{:?}", task.error);
                queue.output_path(&task.id).unwrap()
            })
            .collect();
        let filenames = |directory: &Path, extension: &str| {
            let mut names: Vec<_> = fs::read_dir(directory)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == extension))
                .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        let transcripts = filenames(&outputs[0], "txt");
        assert_eq!(transcripts.len(), 2);
        assert!(transcripts[0].ends_with(".en.txt") && transcripts[1].ends_with(".fr.txt"));
        assert!(outputs[1].to_string_lossy().ends_with(".en.txt"));
        assert_eq!(filenames(outputs[2].parent().unwrap(), "srt").len(), 0);
        assert_eq!(filenames(outputs[3].parent().unwrap(), "srt").len(), 2);
        let ffprobe_name = format!("ffprobe{}", std::env::consts::EXE_SUFFIX);
        let bundled_probe = resources.join("tools").join(&ffprobe_name);
        let ffprobe = if bundled_probe.is_file() {
            bundled_probe
        } else {
            ffprobe_name.into()
        };
        for video in &outputs[2..] {
            let review = crate::history_merge::inspect_output(video, &ffprobe)
                .await
                .unwrap();
            let review = serde_json::to_value(review).unwrap();
            let languages = review["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|track| track["kind"] == "subtitle")
                .map(|track| track["language"].as_str().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(languages, ["eng", "fra"]);
            let streams = Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "s",
                    "-show_entries",
                    "stream_tags=language",
                    "-of",
                    "csv=p=0",
                ])
                .arg(video)
                .output()
                .unwrap();
            assert!(streams.status.success());
            assert_eq!(
                String::from_utf8_lossy(&streams.stdout)
                    .lines()
                    .collect::<Vec<_>>(),
                ["eng", "fra"]
            );
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn reports_real_split_stream_progress_and_merge() {
    use crate::{
        engine::{DownloadOutcome, Update},
        model::{DownloadStep, DownloadStepKind, TrackPosition},
    };
    use std::cell::RefCell;
    use tokio::sync::watch;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let analyzed = tools
            .analyze(
                vec![
                    format!("{base}/geometry-choices.mpd"),
                    format!("{base}/master.m3u8"),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analyzed.items.len(), 2);
        let mut recipe = options(Mode::Video);
        recipe.advanced.format_selector = Some("geometry-portrait+geometry-audio".into());
        recipe.container = "mkv".into();
        recipe.advanced.embed_info_json = true;
        let mut hls = options(Mode::Video);
        hls.advanced.write_info_json = true;
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let mut items = analyzed.items.into_iter();
        queue.enqueue(vec![items.next().unwrap()], recipe).unwrap();
        queue.enqueue(items.collect(), hls).unwrap();
        for task in &queue.snapshot().tasks {
            let steps = RefCell::new(Vec::new());
            let (_cancel, cancelled) = watch::channel(false);
            let (_finish, finish) = watch::channel(false);
            let output = tools
                .download(task, &settings, cancelled, finish, None, |event| {
                    let step = match event {
                        Update::Transfer { step, .. } => step,
                        Update::MergingTracks => Some(DownloadStep {
                            kind: DownloadStepKind::Merging,
                            track: None,
                        }),
                        _ => None,
                    };
                    if let Some(step) = step {
                        let mut steps = steps.borrow_mut();
                        if steps.last() != Some(&step) {
                            steps.push(step);
                        }
                    }
                })
                .await
                .unwrap();
            assert!(matches!(output, DownloadOutcome::Published(_)));
            let directory = crate::engine::staging_dir(task);
            let json = fs::read_dir(&directory)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name().unwrap().to_string_lossy().ends_with(".info.json")
                })
                .unwrap();
            let saved = serde_json::to_value(
                crate::output_inventory::source_preview(&json).unwrap(),
            )
            .unwrap();
            let tracks = saved["selectedTracks"].as_array().unwrap();
            assert_eq!(tracks.len(), 2);
            assert_eq!(tracks[0]["kind"], "video");
            assert_eq!(tracks[1]["kind"], "audio");
            if task.options.advanced.embed_info_json {
                let path = fs::read_dir(&directory)
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .find(|path| path.extension().is_some_and(|extension| extension == "mkv"))
                    .unwrap();
                let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
                let embedded =
                    crate::history_merge::embedded_source::extract(&path, ffmpeg, ffprobe)
                        .await
                        .unwrap();
                let info =
                    crate::output_inventory::embedded_source_preview(embedded.path()).unwrap();
                assert_eq!(
                    serde_json::to_value(info).unwrap()["selectedTracks"],
                    saved["selectedTracks"]
                );
                assert_eq!(tracks[0]["id"], "geometry-portrait");
                assert_eq!(tracks[0]["height"], 1920);
                assert_eq!(tracks[1]["id"], "geometry-audio");
            }
            assert_eq!(
                steps.into_inner(),
                [
                    DownloadStep {
                        kind: DownloadStepKind::Video,
                        track: Some(TrackPosition { index: 1, total: 2 }),
                    },
                    DownloadStep {
                        kind: DownloadStepKind::Audio,
                        track: Some(TrackPosition { index: 2, total: 2 }),
                    },
                    DownloadStep {
                        kind: DownloadStepKind::Merging,
                        track: None,
                    },
                ],
                "{}",
                task.item.url
            );
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn keeps_silent_video_only_when_explicitly_allowed() {
    use crate::model::{audio_preference::Fallback, QualityBasis};

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/silent-fallback.m3u8")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let default = DownloadOptions {
            quality_basis: QualityBasis::ShortEdge,
            ..options(Mode::Video)
        };
        let silent = DownloadOptions {
            allow_silent_video: true,
            ..default.clone()
        };
        let audible = DownloadOptions {
            quality: Some(720),
            ..silent.clone()
        };
        let mut requires_audio = silent.clone();
        requires_audio.audio_preference.languages = vec!["en".into()];
        requires_audio.audio_preference.fallback = Fallback::Required;
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        for (recipe, audio) in [
            (default, None),
            (silent, Some("silent")),
            (audible, Some("source")),
            (requires_audio, None),
        ] {
            let result = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let result = serde_json::to_value(result).unwrap();
            let row = &result["rows"][0];
            if let Some(audio) = audio {
                assert_eq!(row["videoAudio"][0], audio, "{row}");
                assert_eq!(row["files"][0]["videoAudio"], audio, "{row}");
            } else {
                assert!(row["files"].as_array().unwrap().is_empty(), "{row}");
            }
            assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        for (task, expected) in tasks.iter().zip([None, Some(0), Some(1), None]) {
            if let Some(expected) = expected {
                assert_eq!(task.status, Status::Done, "{:?}", task.error);
                let check = task.video_audio.values().next().unwrap();
                assert_eq!(check.tracks, expected);
            } else {
                assert_eq!(task.status, Status::Failed, "{:?}", task.error);
            }
        }
    });
}


#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn selects_source_audio_channels_in_preview_and_download() {
    use crate::model::audio_preference::{AudioPreference, Fallback, UNAVAILABLE};

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let analysis = tools
            .analyze(
                vec![
                    format!("{base}/channel-tracks/audio-channels.xml"),
                    format!("{base}/master.m3u8"),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        let [labelled, unknown] = analysis.items.as_slice() else {
            panic!("{:?}", analysis.warnings);
        };
        let recipe = |count, languages: &[&str]| DownloadOptions {
            audio_preference: AudioPreference {
                channels: Some(count),
                languages: languages.iter().map(|code| (*code).into()).collect(),
                fallback: Fallback::Required,
            },
            ..options(Mode::Video)
        };
        let stereo = recipe(2, &["fr", "en"]);
        let surround = recipe(6, &[]);
        let missing = recipe(8, &[]);
        let mut automatic = missing.clone();
        automatic.audio_preference.fallback = Fallback::Automatic;
        let mut manual = missing.clone();
        let video = labelled
            .formats
            .iter()
            .find(|format| format.height.is_some())
            .unwrap();
        let audio = labelled
            .formats
            .iter()
            .find(|format| format.audio_channels == Some(2))
            .unwrap();
        manual.advanced.format_selector = Some(format!("{}+{}", video.id, audio.id));
        let mut audio_only = stereo.clone();
        audio_only.mode = Mode::Audio;
        audio_only.audio_format = "mp3".into();
        let mut m4a = audio_only.clone();
        m4a.audio_format = "m4a".into();
        let mut best = audio_only.clone();
        best.audio_format = "best".into();
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let cases = [
            (labelled, stereo, Some((2, "en"))),
            (labelled, surround, Some((6, "fr"))),
            (labelled, missing.clone(), None),
            (unknown, missing, None),
            (labelled, automatic, None),
            (labelled, manual, Some((2, "en"))),
            (labelled, audio_only, Some((2, "en"))),
            (labelled, m4a, Some((2, "en"))),
            (labelled, best, Some((2, "en"))),
        ];
        let mut expected_outputs = Vec::new();
        for (item, recipe, expected) in cases {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let row = &plan["rows"][0];
            let warning = row["warning"].as_str().unwrap_or_default();
            let selected_audio = row["tracks"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|track| track["kind"] == "audio");
            if let Some((channels, language)) = expected {
                let track = selected_audio.unwrap();
                assert_eq!(track["audioChannels"], channels, "{row}");
                assert_eq!(
                    track["language"]
                        .as_str()
                        .and_then(crate::model::audio_preference::canonical_code)
                        .as_deref(),
                    Some(language),
                    "{row}"
                );
                assert!(!warning.contains("未匹配所选声道"), "{row}");
            } else if recipe.audio_preference.fallback == Fallback::Automatic {
                assert!(warning.contains("未匹配所选声道"), "{row}");
                assert!(
                    matches!(
                        selected_audio.unwrap()["audioChannels"].as_u64(),
                        Some(2 | 6)
                    ),
                    "{row}"
                );
            } else {
                assert!(warning.contains(UNAVAILABLE), "{row}");
                assert_eq!(row["files"], serde_json::json!([]), "{row}");
            }
            expected_outputs.push(selected_audio.and_then(|track| track["audioChannels"].as_u64()));
            assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), expected_outputs.len());
        for (task, channels) in tasks.iter().zip(expected_outputs) {
            let Some(channels) = channels else {
                assert_eq!(task.status, Status::Failed, "{:?}", task.error);
                assert!(queue.output_path(&task.id).is_err());
                continue;
            };
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let path = queue.output_path(&task.id).unwrap();
            if matches!(task.options.audio_format.as_str(), "m4a" | "best")
                && task.options.mode == Mode::Audio
            {
                assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("m4a"));
            }
            let probe = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "a",
                    "-show_entries",
                    "stream=channels",
                    "-of",
                    "csv=p=0",
                ])
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                probe.status.success(),
                "{}",
                String::from_utf8_lossy(&probe.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&probe.stdout).trim(),
                channels.to_string(),
                "{path:?} ({:?})",
                task.options.mode
            );
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn copies_aac_into_m4a_without_changing_the_audio() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let sources = ["audio-adts.aac", "geometry-audio.m4a", "fixture.mp4"];
        let links: Vec<_> = sources
            .iter()
            .map(|name| format!("{base}/{name}"))
            .collect();
        let analysis = tools
            .analyze(links.clone(), &settings.connection)
            .await
            .unwrap();
        assert_eq!(
            analysis.items.len(),
            sources.len(),
            "{:?}",
            analysis.warnings
        );
        let queue =
            Queue::open(&root.path().join("queue.sqlite3"), settings, tools.clone()).unwrap();
        let mut recipe = options(Mode::Audio);
        recipe.audio_format = "m4a".into();
        assert_eq!(
            queue.enqueue(analysis.items, recipe).unwrap().added,
            sources.len()
        );
        let tasks = wait_for_finished(&queue).await;
        let decoded_hash = |source: &str| {
            let output = Command::new(ffmpeg)
                .args([
                    "-v", "error", "-xerror", "-i", source, "-map", "0:a:0", "-f", "hash", "-hash",
                    "SHA256", "-",
                ])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        for task in &tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let path = queue.output_path(&task.id).unwrap();
            assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("m4a"));
            let media = crate::history_merge::inspect_output(&path, ffprobe)
                .await
                .unwrap();
            assert_eq!(media.tracks.len(), 1);
            assert_eq!(media.tracks[0].kind, "audio");
            assert_eq!(media.tracks[0].codec.as_deref(), Some("aac"));
            assert_eq!(
                decoded_hash(path.to_str().unwrap()),
                decoded_hash(&task.item.url),
                "{}",
                task.item.url
            );
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn known_source_access_is_filtered_in_plan_and_queue_only_when_enabled() {
    use crate::{model::MediaAvailability, selection::Rejection};

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let mut original = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        original.availability = Some(MediaAvailability::NeedsAuth);
        let mut hidden = original.clone();
        hidden.url = format!("{base}/missing-access-fixture.mp4");
        let mut unlisted = original.clone();
        unlisted.url = format!("{base}/fixture.mp4?access=unlisted");
        unlisted.availability = Some(MediaAvailability::Unlisted);
        let mut unknown = original.clone();
        unknown.url = format!("{base}/fixture.mp4?access=unknown");
        unknown.availability = None;
        let mut skip = options(Mode::Video);
        skip.selection.metadata.skip_restricted = true;
        let ordinary = options(Mode::Video);
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        for (recipe, items, expected) in [
            (
                skip,
                vec![hidden, unlisted, unknown],
                vec![true, false, false],
            ),
            (ordinary, vec![original], vec![false]),
        ] {
            let plan = tools
                .simulate_download_plan(
                    items.clone(),
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let rows = plan["rows"].as_array().unwrap();
            assert_eq!(rows.len(), expected.len());
            for (row, filtered) in rows.iter().zip(expected) {
                assert_eq!(
                    row["filtered"].as_bool().unwrap_or_default(),
                    filtered,
                    "{row}"
                );
                if filtered {
                    assert_eq!(
                        row["warning"],
                        Rejection::RestrictedSource.message(),
                        "{row}"
                    );
                } else {
                    assert_eq!(row["files"].as_array().unwrap().len(), 1, "{row}");
                }
            }
            let count = items.len();
            assert_eq!(queue.enqueue(items, recipe).unwrap().added, count);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].status, Status::Filtered, "{:?}", tasks[0].error);
        assert_eq!(
            tasks[0].error.as_deref(),
            Some(Rejection::RestrictedSource.message())
        );
        assert!(!crate::engine::published_dir(&tasks[0]).exists());
        for task in &tasks[1..] {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            assert!(queue.output_path(&task.id).unwrap().is_file());
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn filters_source_orientation_consistently_in_preview_and_queue() {
    use crate::model::{video_picture::Orientation, QualityBasis};
    use crate::selection::Rejection;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let sources = [
            "master.m3u8",
            "geometry-portrait.mpd",
            "geometry-square.mpd",
            "fixture.mp4",
            "geometry-audio.m4a",
            "geometry-choices.mpd",
        ];
        let links = sources
            .iter()
            .map(|source| format!("{base}/{source}"))
            .collect();
        let analysis = tools.analyze(links, &settings.connection).await.unwrap();
        let [landscape, portrait, square, unknown, audio, mixed] = analysis.items.as_slice() else {
            panic!("{:?}", analysis.warnings);
        };
        assert_eq!(landscape.video_orientation(), Some(Orientation::Landscape));
        assert_eq!(portrait.video_orientation(), Some(Orientation::Portrait));
        assert_eq!(square.video_orientation(), Some(Orientation::Square));
        assert_eq!(unknown.video_orientation(), None);
        let queue = Queue::open(
            &root.path().join("queue.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();

        let mut strict = options(Mode::Video);
        strict.selection.orientation = Some(Orientation::Portrait);
        strict.quality = Some(1080);
        strict.quality_basis = QualityBasis::ShortEdge;
        let mut optional = options(Mode::Video);
        optional.selection.orientation = Some(Orientation::Portrait);
        optional.selection.allow_unknown_orientation = true;
        let mut square_only = options(Mode::Video);
        square_only.selection.orientation = Some(Orientation::Square);
        square_only.selection.title_contains = Some("geometry".into());
        square_only.selection.filters =
            vec!["!is_live".into(), "title='An alternate title'".into()];
        let mut resolution_floor = options(Mode::Video);
        resolution_floor.selection.min_source_resolution = Some(1080);
        resolution_floor.quality = None;
        let mut capped_output = resolution_floor.clone();
        capped_output.quality = Some(720);
        capped_output.quality_basis = QualityBasis::ShortEdge;
        let scenarios = [
            (
                strict,
                vec![
                    (landscape, false),
                    (portrait, true),
                    (square, false),
                    (unknown, false),
                    (audio, false),
                ],
                Rejection::Orientation,
            ),
            (
                optional,
                vec![(unknown, true), (audio, false), (landscape, false)],
                Rejection::Orientation,
            ),
            (
                square_only,
                vec![(square, true), (portrait, false)],
                Rejection::OrientationAndRules,
            ),
            (
                resolution_floor,
                vec![
                    (landscape, false),
                    (portrait, true),
                    (square, false),
                    (unknown, false),
                    (audio, false),
                ],
                Rejection::SourceResolution,
            ),
            (capped_output, vec![(mixed, true)], Rejection::SourceResolution),
        ];
        let mut outcomes = Vec::new();
        for (recipe, expected, rejection) in scenarios {
            let items: Vec<_> = expected.iter().map(|(item, _)| (*item).clone()).collect();
            let plan = tools
                .simulate_download_plan(
                    items.clone(),
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let rows = plan["rows"].as_array().unwrap();
            assert_eq!(rows.len(), expected.len(), "{plan}");
            for ((item, passes), row) in expected.into_iter().zip(rows) {
                assert_eq!(row["key"], item.identity(), "{row}");
                if passes {
                    assert_eq!(row["files"].as_array().unwrap().len(), 1, "{row}");
                    if item.url == mixed.url {
                        assert!(row["formatIds"].as_array().unwrap().contains(&serde_json::json!("geometry-wide")), "{row}");
                    }
                } else {
                    assert_eq!(row["filtered"], true, "{row}");
                    assert_eq!(row["warning"], rejection.message(), "{row}");
                }
                outcomes.push((passes, rejection));
            }
            let count = items.len();
            assert_eq!(queue.enqueue(items, recipe).unwrap().added, count);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), outcomes.len());
        for (task, (passes, rejection)) in tasks.iter().zip(outcomes) {
            if passes {
                assert_eq!(task.status, Status::Done, "{:?}", task.error);
                assert!(queue.output_path(&task.id).unwrap().is_file());
            } else {
                assert_eq!(task.status, Status::Filtered, "{:?}", task.error);
                assert_eq!(task.error.as_deref(), Some(rejection.message()));
                assert!(!crate::engine::published_dir(task).exists());
            }
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn named_quality_caps_select_portrait_video_and_merge_its_audio() {
    use crate::model::QualityBasis;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let mut analyzed = tools
            .analyze(
                vec![
                    format!("{base}/geometry-choices.mpd"),
                    format!("{base}/geometry-over.mpd"),
                ],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .into_iter();
        let mixed = analyzed.next().unwrap();
        let over = analyzed.next().unwrap();
        let legacy = DownloadOptions {
            quality: Some(1080),
            ..options(Mode::Video)
        };
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("qualityBasis").is_none());
        let legacy: DownloadOptions = serde_json::from_value(serialized).unwrap();
        assert_eq!(legacy.quality_basis, QualityBasis::Height);
        let named = DownloadOptions {
            quality_basis: QualityBasis::ShortEdge,
            ..legacy.clone()
        };
        let mut manual = named.clone();
        manual.advanced.format_selector = Some("geometry-over+geometry-audio".into());
        for (item, recipe, expected) in [
            (&mixed, &legacy, Some(("geometry-lower", 540, 960))),
            (&mixed, &named, Some(("geometry-portrait", 1080, 1920))),
            (&mixed, &manual, Some(("geometry-over", 1440, 2560))),
            (&over, &named, None),
        ] {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let result = serde_json::to_value(plan).unwrap();
            let row = &result["rows"][0];
            if let Some((id, width, height)) = expected {
                assert_eq!(
                    row["formatIds"],
                    serde_json::json!([id, "geometry-audio"]),
                    "{row}"
                );
                assert_eq!(row["tracks"][0]["width"], width, "{row}");
                assert_eq!(row["tracks"][0]["height"], height, "{row}");
                assert_eq!(row["videoAudio"], serde_json::json!(["merge"]), "{row}");
                assert_eq!(row["files"][0]["videoAudio"], "merge", "{row}");
            } else {
                assert_eq!(row["files"], serde_json::json!([]), "{row}");
                assert!(
                    row["warning"]
                        .as_str()
                        .unwrap()
                        .contains("未找到符合画质上限"),
                    "{row}"
                );
            }
        }
        let path = root.path().join("queue.sqlite3");
        let mut picture_only = named.clone();
        picture_only.advanced.format_selector = Some("geometry-portrait".into());
        let plan = tools
            .simulate_download_plan(
                vec![mixed.clone()],
                picture_only.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert_eq!(plan["rows"][0]["videoAudio"], serde_json::json!(["silent"]));
        assert_eq!(plan["rows"][0]["files"][0]["videoAudio"], "silent");
        let queue = Queue::open(&path, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        assert_eq!(queue.enqueue(vec![mixed.clone()], named.clone()).unwrap().added, 1);
        assert_eq!(queue.enqueue(vec![over], named).unwrap().added, 1);
        assert_eq!(queue.enqueue(vec![mixed], picture_only).unwrap().added, 1);
        drop(queue);
        let queue = Queue::open(&path, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        assert_eq!(tasks[0].options.quality_basis, QualityBasis::ShortEdge);
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let assert_output = |task: &Task, width, height| {
            let (_, output) = crate::output_inventory::playback_selection(task)
                .unwrap()
                .unwrap();
            let measured = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_type,width,height",
                    "-of",
                    "json",
                ])
                .arg(output)
                .output()
                .unwrap();
            assert!(measured.status.success());
            let streams: serde_json::Value = serde_json::from_slice(&measured.stdout).unwrap();
            assert_eq!(
                streams["streams"],
                serde_json::json!([
                    {"codec_type":"video","width":width,"height":height}, {"codec_type":"audio"},
                ])
            );
        };
        assert_output(&tasks[0], 1080, 1920);
        let check_saved_tracks = |task: &Task, count: usize| {
            let (name, output) = crate::output_inventory::playback_selection(task)
                .unwrap()
                .unwrap();
            assert_eq!(task.video_audio[&name].tracks, count);
            let files = serde_json::to_value(crate::output_inventory::inventory(task).unwrap()).unwrap();
            let file = files["files"].as_array().unwrap().iter()
                .find(|file| file["name"].as_str() == Some(&name)).unwrap();
            assert_eq!(file["videoAudioTracks"], count);
            (name, output)
        };
        check_saved_tracks(&tasks[0], 1);
        assert_eq!(tasks[2].status, Status::Done, "{:?}", tasks[2].error);
        check_saved_tracks(&tasks[2], 0);
        assert_eq!(tasks[1].status, Status::Failed);
        assert_eq!(
            tasks[1].error.as_deref(),
            Some(crate::model::video_picture::QUALITY_CAP_UNAVAILABLE),
            "{:?}",
            tasks[1].diagnostics
        );
        assert!(tasks[1].output_path.is_none());
        queue.set_paused(true).unwrap();
        let failed = &tasks[1];
        let diagnostics =
            serde_json::to_value(queue.task_diagnostics(&failed.id).unwrap()).unwrap();
        assert_eq!(
            diagnostics["retryEdit"]["changes"],
            serde_json::json!(["removeQualityCap"])
        );
        assert!(diagnostics["retryEdit"]["options"]["quality"].is_null());
        let preview = serde_json::to_value(
            queue
                .preview_guided_retries(vec![failed.id.clone()])
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            preview["rows"][0]["changes"],
            diagnostics["retryEdit"]["changes"]
        );
        let request = |changes: serde_json::Value| {
            serde_json::from_value(serde_json::json!({"id":failed.id,"changes":changes})).unwrap()
        };
        let stale = queue
            .apply_guided_retries(vec![request(serde_json::json!(["automaticFormat"]))])
            .unwrap();
        assert_eq!(serde_json::to_value(stale).unwrap()["applied"], 0);
        assert_eq!(queue.snapshot().tasks[1].id, failed.id);
        let applied = queue
            .apply_guided_retries(vec![request(preview["rows"][0]["changes"].clone())])
            .unwrap();
        assert_eq!(serde_json::to_value(applied).unwrap()["applied"], 1);
        let pending = &queue.snapshot().tasks[1];
        assert_eq!(pending.status, Status::Waiting);
        assert_eq!(pending.destination, failed.destination);
        assert!(pending.options.quality.is_none());
        assert_eq!(pending.options.quality_basis, QualityBasis::ShortEdge);
        queue.set_paused(false).unwrap();
        let retried = wait_for_finished(&queue).await;
        assert_eq!(retried[1].status, Status::Done, "{:?}", retried[1].error);
        assert_output(&retried[1], 1620, 2400);
        drop(queue);
        let queue = Queue::open(&path, settings, tools).unwrap();
        let saved = queue.snapshot();
        let (name, output) = check_saved_tracks(&saved.tasks[2], 0);
        fs::write(output, b"file replaced in the same location").unwrap();
        let files = serde_json::to_value(crate::output_inventory::inventory(&saved.tasks[2]).unwrap()).unwrap();
        let file = files["files"].as_array().unwrap().iter()
            .find(|file| file["name"].as_str() == Some(&name)).unwrap();
        assert!(file.get("videoAudioTracks").is_none());
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn format_checks_select_the_readable_fallback_in_preview_and_download() {
    use crate::advanced::FormatCheck;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let destination = root.path().join("Downloads");
        let settings = Settings {
            destination: destination.to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/geometry-probe.mpd")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .into_iter()
            .next()
            .unwrap();
        let mut recipe = options(Mode::Video);
        recipe.advanced.format_selector =
            Some("(geometry-over+geometry-audio)/(geometry-portrait+geometry-audio)".into());
        for (check, expected, label) in [
            (None, "geometry-over", None),
            (Some(FormatCheck::Disabled), "geometry-over", None),
            (Some(FormatCheck::Selected), "geometry-portrait", Some("selected")),
            (Some(FormatCheck::All), "geometry-portrait", Some("all")),
        ] {
            recipe.advanced.format_check = check;
            let preview = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let report = serde_json::to_value(preview).unwrap();
            let row = &report["rows"][0];
            assert_eq!(
                row["formatIds"], serde_json::json!([expected, "geometry-audio"]), "{row}"
            );
            assert_eq!(
                row.get("formatCheck").and_then(|value| value.as_str()), label, "{row}"
            );
        }
        let mut unavailable = recipe.clone();
        unavailable.advanced.format_selector = Some("geometry-over+geometry-audio".into());
        let preview = tools
            .simulate_download_plan(
                vec![item.clone()],
                unavailable,
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let report = serde_json::to_value(preview).unwrap();
        let row = &report["rows"][0];
        assert_eq!(row["files"], serde_json::json!([]), "{row}");
        assert_eq!(
            row["warning"],
            "试读后没有可用的所选轨道。可更换画质或格式，或稍后重试。"
        );
        assert!(row.get("formatCheck").is_none());
        assert!(!destination.exists(), "format checks must not create download files");

        recipe.advanced.format_check = Some(FormatCheck::Selected);
        let queue = Queue::open(&root.path().join("queue.sqlite3"), settings, tools.clone()).unwrap();
        queue.set_paused(false).unwrap();
        assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        let (_, output) = crate::output_inventory::playback_selection(&tasks[0])
            .unwrap()
            .unwrap();
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let measured = Command::new(ffprobe)
            .args([
                "-v", "error", "-show_entries", "stream=codec_type,width,height", "-of", "json",
            ])
            .arg(output)
            .output()
            .unwrap();
        assert!(measured.status.success());
        let streams: serde_json::Value = serde_json::from_slice(&measured.stdout).unwrap();
        assert_eq!(
            streams["streams"],
            serde_json::json!([
                {"codec_type":"video","width":1080,"height":1920}, {"codec_type":"audio"},
            ])
        );
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn automatic_video_selection_keeps_quality_when_remuxing_to_mp4() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/quality-choices.mpd")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(item.heights, [1080, 720, 360]);
        let mut mp4 = options(Mode::Video);
        mp4.quality = Some(720);
        let mut highest = mp4.clone();
        highest.quality = None;
        let mut limited = mp4.clone();
        limited.quality = Some(360);
        let mut webm = highest.clone();
        webm.container = "webm".into();
        let mut manual = highest.clone();
        manual.advanced.format_selector = Some("quality-mp4".into());
        let mut custom = highest.clone();
        custom.advanced.format_sort = Some("+height".into());
        for (recipe, id, width, height) in [
            (&mp4, "quality-vp9", 1280, 720),
            (&highest, "quality-vp9", 1280, 720),
            (&limited, "quality-mp4", 640, 360),
            (&webm, "quality-vp8", 1920, 1080),
            (&manual, "quality-mp4", 640, 360),
            (&custom, "quality-mp4", 640, 360),
        ] {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let result = serde_json::to_value(plan).unwrap();
            let row = &result["rows"][0];
            assert_eq!(row["formatIds"][0], id, "{row}");
            if id == "quality-vp9" {
                assert_eq!(row["formatIds"][1], "quality-audio", "{row}");
                assert_eq!(row["tracks"][1]["kind"], "audio", "{row}");
            }
            assert_eq!(row["tracks"][0]["width"], width, "{row}");
            assert_eq!(row["tracks"][0]["height"], height, "{row}");
        }

        let queue = Queue::open(&root.path().join("queue.sqlite3"), settings, tools.clone()).unwrap();
        queue.enqueue(vec![item.clone()], mp4).unwrap();
        queue.enqueue(vec![item], limited).unwrap();
        let results = wait_for_finished(&queue).await;
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        assert_eq!(results.len(), 2);
        for (task, (height, codec, audio)) in
            results.iter().zip([(720, "vp9", "opus"), (360, "h264", "aac")])
        {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let (_, path) = crate::output_inventory::playback_selection(task)
                .unwrap()
                .unwrap();
            assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("mp4"));
            let measure = |file: &Path| -> serde_json::Value {
                let output = std::process::Command::new(ffprobe)
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "format=format_name:stream=codec_name,height,pix_fmt",
                        "-of",
                        "json",
                    ])
                    .arg(file)
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr),
                );
                serde_json::from_slice(&output.stdout).unwrap()
            };
            let measured = measure(&path);
            assert!(measured["format"]["format_name"]
                .as_str()
                .unwrap()
                .split(',')
                .any(|name| name == "mp4"));
            assert_eq!(measured["streams"][0]["height"], height);
            assert_eq!(measured["streams"][0]["codec_name"], codec);
            assert_eq!(measured["streams"][1]["codec_name"], audio);
            let recommendation =
                crate::editing_video::playback_recommendation(&path, ffprobe, false).await;
            if codec == "h264" {
                assert_eq!(recommendation, None);
                continue;
            }
            assert_eq!(
                recommendation,
                Some(crate::editing_video::PlaybackRecommendation::SaveCopy)
            );
            let original = fs::read(&path).unwrap();
            let copy = path.with_file_name("兼容播放.mp4");
            let (_sender, mut cancelled) = tokio::sync::watch::channel(false);
            crate::editing_video::export(
                &path,
                &copy,
                crate::editing_video::ExportFormat::Mp4,
                ffmpeg,
                ffprobe,
                &mut cancelled,
            )
            .await
            .unwrap();
            let converted = measure(&copy);
            assert_eq!(converted["streams"][0]["codec_name"], "h264");
            assert_eq!(converted["streams"][0]["pix_fmt"], "yuv420p");
            assert_eq!(converted["streams"][0]["height"], height);
            assert_eq!(converted["streams"][1]["codec_name"], "aac");
            let playback = std::process::Command::new(ffmpeg)
                .args(["-v", "error", "-xerror", "-i"])
                .arg(&copy)
                .args(["-map", "0:v:0", "-map", "0:a:0", "-f", "null", "-"])
                .output()
                .unwrap();
            assert!(
                playback.status.success(),
                "{}",
                String::from_utf8_lossy(&playback.stderr)
            );
            assert_eq!(fs::read(path).unwrap(), original);
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn soft_subtitle_mp4_and_legacy_copy_keep_captions_and_originals() {
    use crate::{
        batch_transcription, editing_video, model::TranscriptionSource, output_inventory,
        subtitle_attach,
    };

    async fn check_audio(path: &Path, ffprobe: &Path) {
        let media = crate::history_merge::inspect_output(path, ffprobe)
            .await
            .unwrap();
        let audio: Vec<_> = media
            .tracks
            .iter()
            .filter(|track| track.kind == "audio")
            .map(|track| (track.language.as_deref(), track.default))
            .collect();
        assert_eq!(audio, [(Some("eng"), true), (Some("jpn"), false)]);
    }

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/quality-choices.mpd")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let database = root.path().join("queue.sqlite3");
        let mut queue = Queue::open(&database, settings, tools.clone()).unwrap();
        for height in [360, 720] {
            let mut recipe = options(Mode::Video);
            recipe.quality = Some(height);
            queue.enqueue(vec![item.clone()], recipe).unwrap();
        }
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 2);
        let (_sender, mut cancel) = tokio::sync::watch::channel(false);
        let caption = "1\n00:00:00,120 --> 00:00:00,580\n原字幕时间轴\n\n2\n00:00:00,720 --> 00:00:00,900\n中文字幕第二行\n";
        let caption_path = root.path().join("source.srt");
        fs::write(&caption_path, caption).unwrap();
        let track = || subtitle_attach::Track {
            path: caption_path.clone(),
            language: "zho".into(),
            title: "简体中文".into(),
            offset_millis: 0,
        };
        let packet_hash = |path: &Path, stream| {
            let output = Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(path)
                .args(["-map", stream, "-c", "copy", "-f", "hash", "-"])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output.stdout
        };
        let captions_in = |path: &Path| {
            let output = Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(path)
                .args(["-map", "0:s:0", "-f", "srt", "-"])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout)
                .unwrap()
                .replace("\r\n", "\n")
        };

        for task in tasks {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let (name, source) = output_inventory::playback_selection(&task)
                .unwrap()
                .unwrap();
            let source_bytes = fs::read(&source).unwrap();
            let recode = editing_video::caption_mp4_needs_conversion(&source, ffprobe, &mut cancel)
                .await
                .unwrap();
            assert_eq!(recode, task.options.quality == Some(720));
            let scratch = tempfile::tempdir_in(root.path()).unwrap();
            let new = scratch.path().join("软字幕.mp4");
            batch_transcription::attach_soft_subtitles(
                &source,
                &new,
                track(),
                subtitle_attach::Container::Mp4,
                recode,
                None,
                (ffmpeg, ffprobe),
                &mut cancel,
            )
            .await
            .unwrap();
            let media = crate::history_merge::inspect_output(&new, ffprobe)
                .await
                .unwrap();
            let video = media
                .tracks
                .iter()
                .find(|track| track.kind == "video")
                .unwrap();
            let audio = media
                .tracks
                .iter()
                .find(|track| track.kind == "audio")
                .unwrap();
            let subtitle = media
                .tracks
                .iter()
                .find(|track| track.kind == "subtitle")
                .unwrap();
            assert_eq!(video.codec.as_deref(), Some("h264"));
            assert_eq!(
                serde_json::to_value(video).unwrap()["height"],
                serde_json::json!(task.options.quality)
            );
            assert_eq!(audio.codec.as_deref(), Some("aac"));
            assert_eq!(subtitle.codec.as_deref(), Some("mov_text"));
            assert_eq!(subtitle.language.as_deref(), Some("zho"));
            assert!(subtitle.default);
            assert_eq!(captions_in(&new).trim(), caption.trim());
            let preview = crate::subtitle_export::preview(&new, subtitle.index, ffmpeg, ffprobe)
                .await
                .unwrap();
            let previewed_track = preview.selection;
            let preview = serde_json::to_value(preview).unwrap();
            assert_eq!(preview["cues"][0]["startMillis"], 120);
            assert_eq!(preview["cues"][1]["text"], "中文字幕第二行");
            let excerpts = crate::history_clips::export(
                &new,
                vec![crate::clips::ClipRange { start: 0.12, end: 0.58 }],
                crate::history_clips::ExportOptions {
                    destination: scratch.path(),
                    content: crate::history_clips::Content::Video(editing_video::ExportFormat::Mp4),
                    subtitles: false,
                    transcription: None,
                    embedded_subtitle: Some(crate::history_clips::EmbeddedSubtitle {
                        track: previewed_track,
                        include: true,
                    }),
                    ffmpeg,
                    ffprobe,
                },
                cancel.clone(),
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(excerpts.paths.len(), 1);
            let aligned = fs::read_to_string(excerpts.paths[0].with_extension("srt")).unwrap();
            assert!(aligned.contains("00:00:00,000 --> 00:00:00,460\n原字幕时间轴"));
            assert_eq!(fs::read(&source).unwrap(), source_bytes);
            if recode {
                continue;
            }
            for stream in ["0:v:0", "0:a:0"] {
                assert_eq!(packet_hash(&new, stream), packet_hash(&source, stream));
            }

            let dual_audio = scratch.path().join("双音轨.mp4");
            let generated = Command::new(ffmpeg)
                .args(["-v", "error", "-i"])
                .arg(&source)
                .args([
                    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100",
                    "-map", "0:v:0", "-map", "0:a:0", "-map", "1:a:0", "-c", "copy",
                    "-c:a:1", "aac", "-metadata:s:a:0", "language=jpn",
                    "-metadata:s:a:1", "language=eng", "-disposition:a:0", "default",
                    "-disposition:a:1", "0", "-shortest",
                ])
                .arg(&dual_audio)
                .output()
                .unwrap();
            assert!(
                generated.status.success(),
                "{}",
                String::from_utf8_lossy(&generated.stderr)
            );
            fs::copy(&dual_audio, &source).unwrap();
            let source_bytes = fs::read(&source).unwrap();
            let old = source.with_file_name("旧版 - 软字幕.mkv");
            batch_transcription::attach_soft_subtitles(
                &source,
                &old,
                track(),
                subtitle_attach::Container::Mkv,
                false,
                Some(1),
                (ffmpeg, ffprobe),
                &mut cancel,
            )
            .await
            .unwrap();
            queue
                .record_transcription_files(
                    &task.id,
                    TranscriptionSource {
                        name: name.clone(),
                        stamp: None,
                        audio_stream: None,
                    },
                    &source,
                    &[&old],
                    false,
                    None,
                )
                .unwrap();
            let task = queue.finished_task(&task.id).unwrap();
            let old_name = &task.transcription_files[0];
            assert!(output_inventory::is_transcribed_mkv(&task, old_name));
            assert_eq!(
                editing_video::playback_recommendation(&old, ffprobe, true).await,
                Some(editing_video::PlaybackRecommendation::SaveSubtitleCopy)
            );
            let existing = old.with_extension("mp4");
            fs::write(&existing, b"existing file").unwrap();
            let old_bytes = fs::read(&old).unwrap();
            let copy = batch_transcription::compatible_playback_copy(
                &queue,
                &task.id,
                old_name,
                &old,
                ffmpeg,
                ffprobe,
                &mut cancel,
            )
            .await
            .unwrap();
            assert_eq!(copy, old.with_file_name("旧版 - 软字幕 (2).mp4"));
            check_audio(&copy, ffprobe).await;
            assert_eq!(captions_in(&copy).trim(), captions_in(&old).trim());
            assert_eq!(fs::read(&old).unwrap(), old_bytes);
            assert_eq!(fs::read(&existing).unwrap(), b"existing file");
            for stream in ["0:v:0", "0:a:0", "0:a:1"] {
                assert_eq!(packet_hash(&copy, stream), packet_hash(&old, stream));
            }
            let versions = queue.finished_task(&task.id).unwrap();
            assert_eq!(versions.transcription_files.len(), 2);
            assert_eq!(
                output_inventory::file(&versions, &versions.transcription_files[1]).unwrap(),
                copy
            );

            let saved_caption = source.with_file_name("课程片段 - 转写.srt");
            fs::write(&saved_caption, caption).unwrap();
            let source_stamp = crate::automatic_transcription::SourceStamp::from_metadata(
                &source.metadata().unwrap(),
            );
            queue
                .record_transcription_files(
                    &task.id,
                    TranscriptionSource {
                        name: name.clone(),
                        stamp: source_stamp,
                        audio_stream: Some(2),
                    },
                    &source,
                    &[&saved_caption],
                    false,
                    None,
                )
                .unwrap();
            let settings = queue.settings();
            drop(queue);
            queue = Queue::open(&database, settings, tools.clone()).unwrap();
            let did_not_overwrite = source.with_file_name("课程片段 - 转写 - 软字幕.mp4");
            fs::write(&did_not_overwrite, b"reserved").unwrap();
            let saved_source = crate::batch_media::Source::History {
                task_id: task.id.clone(),
                name: name.clone(),
            };
            let (_stopped, mut cancelled) = tokio::sync::watch::channel(true);
            assert!(batch_transcription::video_from_saved_subtitle(
                &queue,
                &saved_source,
                "课程片段 - 转写.srt",
                batch_transcription::VideoMode::Soft,
                (ffmpeg, ffprobe),
                &mut cancelled,
                None,
                |_| {},
            )
            .await
            .is_err());
            assert!(!did_not_overwrite.with_extension("mkv").is_file());
            for (mode, extension) in [
                (batch_transcription::VideoMode::SoftMp4, "mp4"),
                (batch_transcription::VideoMode::Soft, "mkv"),
            ] {
                let version = batch_transcription::video_from_saved_subtitle(
                    &queue,
                    &saved_source,
                    "课程片段 - 转写.srt",
                    mode,
                    (ffmpeg, ffprobe),
                    &mut cancel,
                    None,
                    |_| {},
                )
                .await
                .unwrap();
                assert_eq!(version.parent(), source.parent());
                assert_eq!(version.extension().unwrap(), extension);
                assert_eq!(captions_in(&version).trim(), caption.trim());
                check_audio(&version, ffprobe).await;
                for (output_track, source_track) in [
                    ("0:v:0", "0:v:0"),
                    ("0:a:0", "0:a:1"),
                    ("0:a:1", "0:a:0"),
                ] {
                    assert_eq!(
                        packet_hash(&version, output_track),
                        packet_hash(&source, source_track)
                    );
                }
                let entry = queue.finished_task(&task.id).unwrap();
                let inventory =
                    serde_json::to_value(output_inventory::inventory(&entry).unwrap()).unwrap();
                let version_name = version.file_name().and_then(|value| value.to_str());
                assert!(inventory["files"].as_array().unwrap().iter().any(|file| {
                    file["name"].as_str() == version_name
                        && file["transcriptionOrigin"]
                            == serde_json::json!({
                                "name": name, "verified": true, "video": true, "audioStream": 2
                            })
                }));
            }
            assert!(source
                .with_file_name("课程片段 - 转写 - 软字幕 (2).mp4")
                .is_file());
            assert_eq!(fs::read(&did_not_overwrite).unwrap(), b"reserved");
            assert_eq!(fs::read(&source).unwrap(), source_bytes);
            assert_eq!(fs::read_to_string(&saved_caption).unwrap(), caption);
            assert_ne!(name, old_name.as_str());
            assert!(batch_transcription::video_from_saved_subtitle(
                &queue,
                &crate::batch_media::Source::History {
                    task_id: task.id.clone(),
                    name: old_name.clone()
                },
                "课程片段 - 转写.srt",
                batch_transcription::VideoMode::Soft,
                (ffmpeg, ffprobe),
                &mut cancel,
                None,
                |_| {},
            )
            .await
            .is_err());

            use crate::queue::manual_transcription::{Job, Work};
            let job_id = Uuid::new_v4();
            let job = Job::new(
                job_id,
                Work::SavedSubtitleVideo {
                    subtitle: "课程片段 - 转写.srt".into(),
                    video: batch_transcription::VideoMode::Hard,
                },
                vec![saved_source.clone()],
                &Default::default(),
                None,
            )
            .unwrap();
            queue.save_manual_transcription_job(&job).unwrap();
            let (stop, mut stopped) = tokio::sync::watch::channel(false);
            let hard_output = source.with_file_name("课程片段 - 转写 - 硬字幕.mp4");
            assert!(batch_transcription::video_from_saved_subtitle(
                &queue,
                &saved_source,
                "课程片段 - 转写.srt",
                batch_transcription::VideoMode::Hard,
                (ffmpeg, ffprobe),
                &mut stopped,
                Some(job_id),
                |progress| {
                    if progress.stage == batch_transcription::Stage::RenderCaptions {
                        stop.send_replace(true);
                    }
                },
            )
            .await
            .is_err());
            assert!(!hard_output.exists());
            queue
                .finish_manual_transcription_job(job_id, true, false, None, std::iter::empty())
                .unwrap();
            let resumed = queue.resume_manual_transcription_job(job_id, false).unwrap();
            assert_eq!(resumed.pending_sources(), vec![saved_source.clone()]);
            let Work::SavedSubtitleVideo { subtitle, video } = resumed.work else {
                panic!("caption render settings must survive stopping the job");
            };
            let stages = std::sync::Mutex::new(Vec::new());
            let rendered = batch_transcription::video_from_saved_subtitle(
                &queue,
                &saved_source,
                &subtitle,
                video,
                (ffmpeg, ffprobe),
                &mut cancel,
                Some(job_id),
                |progress| {
                    stages
                        .lock()
                        .unwrap()
                        .push((progress.stage, progress.percent))
                },
            )
            .await
            .unwrap();
            assert_eq!(rendered, hard_output);
            check_audio(&hard_output, ffprobe).await;
            assert!(stages
                .into_inner()
                .unwrap()
                .contains(&(batch_transcription::Stage::RenderCaptions, Some(0))));
            let media = crate::history_merge::inspect_output(&rendered, ffprobe)
                .await
                .unwrap();
            assert!(media.tracks.iter().any(|track| track.kind == "audio"));
            assert!(media.tracks.iter().all(|track| track.kind != "subtitle"));
            assert_eq!(fs::read(&source).unwrap(), source_bytes);
            assert_eq!(fs::read_to_string(&saved_caption).unwrap(), caption);
            queue
                .finish_manual_transcription_job(job_id, false, false, None, std::iter::empty())
                .unwrap();
            let reopened = Queue::open(
                &root.path().join("queue.sqlite3"),
                queue.snapshot().settings,
                tools.clone(),
            )
            .unwrap();
            let restored = reopened.finished_task(&task.id).unwrap();
            assert_eq!(restored.transcription_files.len(), 6);
            assert_eq!(
                reopened.manual_transcription_file(job_id, 0, 0).unwrap(),
                hard_output
            );
            let records =
                serde_json::to_value(reopened.list_manual_transcription_jobs().unwrap()).unwrap();
            assert_eq!(records[0]["phase"], "finished");
            assert_eq!(records[0]["kind"], "savedSubtitleVideo");
            assert_eq!(records[0]["versionsInHistory"], true);
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn reports_missing_requested_attachments_while_keeping_the_video() {
    use crate::model::MissingAttachment::{Cover, Description, EmbeddedSubtitles, Subtitle};

    tauri::async_runtime::block_on(async {
        let work = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES").unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(Path::new(&resources), work.path().join("cache"));
        let database = work.path().join("queue.sqlite3");
        let settings = Settings {
            destination: work.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let cases = [
            (
                "fixture.mp4",
                "en",
                &[Subtitle, Cover, Description, EmbeddedSubtitles][..],
            ),
            ("page.html", "en", &[][..]),
            ("page.html", "de", &[Subtitle, EmbeddedSubtitles][..]),
        ];
        for (path, language, _) in cases {
            let items = tools
                .analyze(vec![format!("{base}/{path}")], &settings.connection)
                .await
                .unwrap()
                .items;
            assert_eq!(items.len(), 1);
            let mut pack = options(Mode::Pack);
            pack.pack_video = true;
            pack.pack_subtitles = true;
            pack.pack_cover = true;
            pack.pack_description = true;
            pack.subtitle_format = "srt".into();
            pack.subtitle_language = Some(language.into());
            pack.advanced.embed_subtitles = true;
            queue.enqueue(items, pack).unwrap();
        }
        let results = wait_for_finished(&queue).await;
        assert_eq!(results.len(), cases.len());
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        for ((result, task), (path, language, missing)) in results
            .iter()
            .zip(reopened.snapshot().tasks)
            .zip(cases)
        {
            assert_eq!(
                result.status,
                Status::Done,
                "{path}/{language}: {:?}",
                result.error
            );
            assert_eq!(task.status, Status::Done);
            assert_eq!(task.missing_attachments, missing, "{path}/{language}");
            let output = reopened.output_path(&task.id).unwrap();
            assert!(output.read_dir().unwrap().any(|file| {
                file.unwrap().path().extension().is_some_and(|ext| ext == "mp4")
            }));
        }
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn reports_partial_subtitles_by_language_in_persisted_downloads() {
    use crate::model::{
        subtitle_preference::{Mode as LanguageMode, SubtitlePreference},
        MissingAttachment, MissingSubtitleTrack, Subtitle,
    };

    tauri::async_runtime::block_on(async {
        let work = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES").unwrap();
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(Path::new(&resources), work.path().join("cache"));
        let database = work.path().join("queue.sqlite3");
        let settings = Settings {
            destination: work.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let cases = [
            ("page.html", "srt", false, false, None),
            ("partial-subtitles.html", "srt", false, false, Some(("fr", Some(false), false))),
            ("partial-subtitles.html", "srt", true, false, Some(("fr", Some(false), true))),
            ("partial-subtitles.html", "original", true, false, Some(("fr", Some(false), true))),
            ("partial-subtitles.html", "srt", false, true, Some(("de", None, false))),
        ];
        let full = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let partial = tools
            .analyze(vec![format!("{base}/partial-subtitles.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(full.subtitles.len(), 2);
        assert_eq!(partial.subtitles.len(), 1);
        for (page, format, stale, preference, _) in cases {
            let mut item = if page == "page.html" { full.clone() } else { partial.clone() };
            if stale {
                item.subtitles.push(Subtitle {
                    id: "fr".into(),
                    label: "French".into(),
                    automatic: false,
                    formats: vec!["vtt".into()],
                });
            }
            let mut pack = options(Mode::Pack);
            pack.pack_video = true;
            pack.pack_subtitles = true;
            pack.pack_cover = false;
            pack.pack_description = false;
            pack.subtitle_format = format.into();
            pack.advanced.embed_subtitles = format != "original";
            if preference {
                pack.subtitle_preference = Some(SubtitlePreference {
                    languages: vec!["en".into(), "de".into()],
                    fallback: Default::default(),
                    mode: LanguageMode::Each,
                    manual_only: true,
                });
            } else {
                pack.subtitle_tracks = ["en", "fr"].map(|id| SubtitleChoice {
                    id: id.into(),
                    automatic: false,
                }).into();
            }
            queue.enqueue_again(vec![item], pack).unwrap();
        }
        let results = wait_for_finished(&queue).await;
        assert_eq!(results.len(), cases.len());
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        let snapshot = reopened.snapshot();
        for (task, (page, format, stale, preference, missing)) in snapshot.tasks.iter().zip(cases) {
            assert_eq!(task.status, Status::Done, "{page}/{format}/{stale}/{preference}: {:?}", task.error);
            let expected_tracks = missing.map(|(id, automatic, file_only)| MissingSubtitleTrack {
                id: id.into(), automatic, file_only,
            }).into_iter().collect::<Vec<_>>();
            assert_eq!(task.missing_subtitle_tracks, expected_tracks);
            let mut expected = Vec::new();
            if missing.is_some() {
                expected.push(MissingAttachment::Subtitle);
                if format != "original" {
                    expected.push(MissingAttachment::EmbeddedSubtitles);
                }
            }
            assert_eq!(task.missing_attachments, expected);
            let output = reopened.output_path(&task.id).unwrap();
            let suffix = if format == "original" { ".en.vtt" } else { ".en.srt" };
            assert!(output.read_dir().unwrap().any(|file| {
                file.unwrap().file_name().to_string_lossy().ends_with(suffix)
            }));
        }
        use crate::history_export::{write_export, ExportFormat};
        let json_path = work.path().join("history.json");
        write_export(&json_path, ExportFormat::Json, &snapshot.tasks).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(json_path).unwrap()).unwrap();
        assert_eq!(json[1]["missingSubtitleTracks"], serde_json::json!([{
            "id": "fr", "automatic": false
        }]));
        assert_eq!(json[2]["missingSubtitleTracks"][0]["fileOnly"], true);
        let csv_path = work.path().join("history.csv");
        write_export(&csv_path, ExportFormat::Csv, &snapshot.tasks).unwrap();
        let csv = fs::read_to_string(csv_path).unwrap();
        assert!(csv.contains("字幕文件（fr）、内嵌字幕（fr）"));
        assert!(csv.contains("字幕文件（fr）、内嵌字幕\""));
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and the local transfer fixture"]
fn recovers_download_attachments_without_refetching_the_video() {
    tauri::async_runtime::block_on(async {
        let work = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES").unwrap();
        let tools = Tools::discover(Path::new(&resources), work.path().join("cache"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let run = Uuid::new_v4();
        let client = reqwest::Client::new();
        let stats = || async {
            let response = client
                .get(format!("{base}/transfer-stats?run={run}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&response).unwrap()
        };
        let destination = work.path().join("作品");
        fs::create_dir(&destination).unwrap();
        let settings = Settings {
            destination: destination.to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let database = work.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_archive_skipping(true).unwrap();
        let mut original_options = options(Mode::Video);
        original_options.include_subtitles = true;
        original_options.subtitle_language = Some("de".into());
        let items = tools
            .analyze(
                vec![format!("{base}/transfer-attachment-repair.html?run={run}")],
                &Default::default(),
            )
            .await
            .unwrap();
        assert_eq!(items.items.len(), 1, "{:?}", items.warnings);
        queue.enqueue(items.items, original_options).unwrap();
        let original = wait_for_finished(&queue).await.remove(0);
        assert_eq!(original.status, Status::Done, "{:?}", original.error);
        assert_eq!(
            original.missing_attachments,
            [crate::model::MissingAttachment::Subtitle]
        );
        let path = queue.output_path(&original.id).unwrap();
        let original_bytes = fs::read(&path).unwrap();
        assert_eq!(queue.archive_info().unwrap().count, 1);
        let before = stats().await;
        assert!(before["attachment-repair"]["attempts"].as_u64().unwrap() > 0);

        let mut previous = original.item.clone();
        previous.is_flat = true;
        let current = tools
            .batch_media_details(vec![previous], &Default::default(), Some(&queue))
            .await
            .unwrap()
            .items;
        assert_eq!(current.len(), 1);
        assert_eq!(current[0].identity(), original.item.identity());
        let mut attachments = options(Mode::Pack);
        attachments.pack_video = false;
        attachments.pack_subtitles = true;
        attachments.pack_cover = true;
        attachments.pack_description = true;
        attachments.subtitle_language = Some("en".into());
        let recovered_id = queue
            .enqueue_attachment_recovery(&original.id, current[0].clone(), attachments.clone())
            .unwrap()
            .task_id
            .unwrap();
        let results = wait_for_finished(&queue).await;
        assert_eq!(results.len(), 2);
        let recovered = &results[1];
        assert_eq!(recovered.id, recovered_id);
        assert_eq!(recovered.status, Status::Done, "{:?}", recovered.error);
        assert_eq!(recovered.attachment_recovery_sources, [original.id.clone()]);
        assert!(
            recovered.missing_attachments.is_empty(),
            "{:?}",
            recovered.missing_attachments
        );
        let recovered_folder = queue.output_path(&recovered.id).unwrap();
        assert_ne!(recovered_folder, path.parent().unwrap());
        let extensions = recovered_folder
            .read_dir()
            .unwrap()
            .filter_map(|file| file.unwrap().path().extension()?.to_str().map(str::to_owned))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(extensions, ["description", "jpg", "srt"].map(str::to_owned).into());
        assert_eq!(fs::read(&path).unwrap(), original_bytes);
        assert_eq!(
            stats().await["attachment-repair"]["attempts"],
            before["attachment-repair"]["attempts"]
        );
        assert_eq!(queue.archive_info().unwrap().count, 1);
        drop(queue);
        let reopened = Queue::open(&database, settings, tools).unwrap();
        let history = reopened.snapshot();
        let recovered = &history.tasks[1];
        assert_eq!(recovered.attachment_recovery_sources, [original.id.clone()]);
        assert_eq!(reopened.output_path(&recovered.id).unwrap(), recovered_folder);
        let repeated = reopened
            .enqueue_attachment_recovery(&original.id, current[0].clone(), attachments)
            .unwrap();
        assert_eq!(repeated.added, 0);
        assert_eq!(
            serde_json::to_value(repeated).unwrap()["skipped"][0]["existingTaskId"],
            recovered_id
        );
        assert_eq!(reopened.snapshot().tasks.len(), 2);
        let status = reopened.attachment_recovery_status(&original.id).unwrap();
        assert!(status.complete.is_empty());
        assert!(status.recovered_subtitle_tracks.is_empty());
        assert_eq!(status.remaining_subtitle_tracks[0].id, "de");
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn recovers_source_information_from_an_actual_download_without_the_sidecar() {
    use crate::{history_merge, output_inventory};

    tauri::async_runtime::block_on(async {
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let work = tempfile::tempdir().unwrap();
        let tools = Tools::discover(&resources, work.path().join("tools-cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let settings = Settings {
            destination: work.path().join("归档素材").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: crate::model::FolderBy::Flat,
        };
        let item = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap();
        let mut recipe = options(Mode::Video);
        recipe.container = "mkv".into();
        recipe.include_subtitles = true;
        recipe.subtitle_language = Some("en".into());
        recipe.advanced.embed_subtitles = true;
        recipe.advanced.embed_info_json = true;
        let queue =
            Queue::open(&work.path().join("queue.sqlite3"), settings, tools.clone()).unwrap();
        queue.enqueue(item.items, recipe).unwrap();
        let finished = wait_for_finished(&queue).await;
        let task = &finished[0];
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        let path = Path::new(task.output_path.as_ref().unwrap());
        let name = path.file_name().unwrap().to_str().unwrap();
        let (path, kind) = output_inventory::review_file(task, name).unwrap();
        assert!(kind == output_inventory::ReviewKind::Media);
        let sidecar = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .ends_with(".info.json")
            })
            .unwrap();
        let expected = fs::read(&sidecar).unwrap();
        fs::remove_file(&sidecar).unwrap();
        let original = fs::read(&path).unwrap();
        let info =
            serde_json::to_value(history_merge::inspect_output(&path, ffprobe).await.unwrap())
                .unwrap();
        assert_eq!(info["embeddedSource"], true);
        assert!(info["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|track| track["kind"] == "subtitle"));
        let recovered = history_merge::embedded_source::extract(&path, ffmpeg, ffprobe)
            .await
            .unwrap();
        assert_eq!(fs::read(recovered.path()).unwrap(), expected);
        assert_eq!(fs::read(&path).unwrap(), original);
        let preview = serde_json::to_value(
            output_inventory::embedded_source_preview(recovered.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(preview["kind"], "source");
        let source_json: serde_json::Value = serde_json::from_slice(&expected).unwrap();
        assert_eq!(preview["title"], source_json["title"]);
        let exported = work.path().join("恢复的资料.info.json");
        crate::portable_file::copy_json(recovered.path(), &exported, "来源信息 JSON").unwrap();
        let imported =
            serde_json::to_value(crate::batch_import::source_info::recover(&[exported]).unwrap())
                .unwrap();
        assert!(imported.to_string().contains("/page.html"));

        let audio = work.path().join("音频归档.mka");
        assert!(Command::new(ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&path)
            .args(["-map", "0:a:0", "-map", "0:t:0", "-c", "copy"])
            .arg(&audio)
            .status()
            .unwrap()
            .success());
        let audio_info = history_merge::inspect_output(&audio, ffprobe)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(audio_info).unwrap()["embeddedSource"],
            true
        );
        let audio_source = history_merge::embedded_source::extract(&audio, ffmpeg, ffprobe)
            .await
            .unwrap();
        assert_eq!(fs::read(audio_source.path()).unwrap(), expected);

        let mut comments =
            vec![serde_json::json!({"id": "root-comment", "parent": "root", "text": "主评论"})];
        comments.extend((0..34).map(|index| {
            serde_json::json!({
                "id": format!("reply-{index}"), "parent": "root-comment", "author": "Studio A",
                "text": format!("剪辑讨论 {index}"), "like_count": index,
            })
        }));
        let input = work.path().join("large-info.json");
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        serde_json::to_writer(
            &mut bytes,
            &serde_json::json!({
                "title": "大容量评论资料", "webpage_url": format!("{base}/page.html"),
                "padding": "x".repeat(17 * 1024 * 1024), "comments": comments,
            }),
        )
        .unwrap();
        fs::write(&input, &bytes).unwrap();
        let archive = work.path().join("内嵌大容量评论.mka");
        assert!(Command::new(ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(&audio)
            .args(["-map", "0:a:0", "-c", "copy", "-attach"])
            .arg(&input)
            .args([
                "-metadata:s:t:0",
                "mimetype=application/json",
                "-metadata:s:t:0",
                "filename=info.json"
            ])
            .arg(&archive)
            .status()
            .unwrap()
            .success());
        let archived_bytes = fs::read(&archive).unwrap();
        fs::remove_file(input).unwrap();
        let attachment = history_merge::embedded_source::extract(&archive, ffmpeg, ffprobe)
            .await
            .unwrap();
        let preview = serde_json::to_value(
            output_inventory::embedded_source_preview(attachment.path()).unwrap(),
        )
        .unwrap();
        assert_eq!(preview["title"], "大容量评论资料");
        let filter =
            serde_json::from_value(serde_json::json!({"query": "studio", "kind": "reply"}))
                .unwrap();
        let page = serde_json::to_value(
            crate::source_comments::page(attachment.path(), &filter, 2).unwrap(),
        )
        .unwrap();
        assert_eq!(page["total"], 35);
        assert_eq!(page["matched"], 34);
        assert_eq!(page["rows"].as_array().unwrap().len(), 4);
        assert_eq!(page["rows"][0]["text"], "剪辑讨论 30");
        let csv = work.path().join("本次筛选.csv");
        assert_eq!(
            crate::source_comments::export(attachment.path(), &csv, &filter).unwrap(),
            34
        );
        let csv = fs::read_to_string(csv).unwrap();
        assert!(csv.contains("\"reply-0\",\"root-comment\",\"Studio A\""));
        assert!(!csv.contains("主评论"));
        let exported = work.path().join("原始大容量信息.json");
        crate::portable_file::copy_json(attachment.path(), &exported, "来源信息 JSON").unwrap();
        assert_eq!(fs::read(exported).unwrap(), bytes);
        assert_eq!(fs::read(archive).unwrap(), archived_bytes);
        let temporary = attachment.path().to_owned();
        drop(attachment);
        assert!(!temporary.exists());
    });
}

#[test]
#[ignore = "requires yt-dlp, FFmpeg, and a running tests/media_fixture.py"]
fn real_media_queue_and_reopen() {
    tauri::async_runtime::block_on(async {
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let dir = FixtureDirectory(
            std::env::temp_dir().join(format!("quickdownload-test-{}", Uuid::new_v4())),
        );
        fs::create_dir(&dir.0).unwrap();
        let resources =
            std::env::var_os("QD_TEST_RESOURCES").map_or_else(|| dir.0.clone(), PathBuf::from);
        let tools = Tools::discover(&resources, dir.0.join("cache"));
        let database = dir.0.join("queue.sqlite3");
        let settings = Settings {
            destination: dir.0.join("成品 Downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection::default(),
            transcription: crate::transcription::TranscriptionSettings::default(),
            folder_by: crate::model::FolderBy::Flat,
        };

        let analysis = tools
            .analyze(
                vec![
                    format!("{base}/master.m3u8"),
                    format!("{base}/page.html"),
                    format!("{base}/fixture.mp4"),
                    "file:///invalid".into(),
                ],
                &settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(analysis.items.len(), 3, "{:?}", analysis.warnings);
        assert_eq!(analysis.warnings.len(), 1);
        let hls = analysis.items[0].clone();
        assert_eq!(hls.heights, vec![360]);
        assert!(hls.subtitles.iter().any(|track| track.id == "en"));

        let caption_page = tools
            .analyze(
                vec![format!("{base}/caption-preview.html")],
                &settings.connection,
            )
            .await
            .unwrap();
        let caption_item = &caption_page.items[0];
        for (id, expected) in [
            ("fr", "Sous-titres de test."),
            ("en", "QuickDownload test subtitle."),
        ] {
            let choice = SubtitleChoice {
                id: id.into(),
                automatic: false,
            };
            let review = tools
                .source_subtitle_preview(caption_item, &choice, &settings.connection)
                .await
                .unwrap();
            let json = serde_json::to_value(review).unwrap();
            assert_eq!(json["kind"], "subtitle");
            assert_eq!(json["cues"].as_array().unwrap().len(), 1);
            assert_eq!(json["cues"][0]["text"], expected);
            assert_eq!(json["cues"][0]["endMillis"], 2000);
        }
        let automatic = tools
            .source_subtitle_preview(
                caption_item,
                &SubtitleChoice {
                    id: "fr".into(),
                    automatic: true,
                },
                &settings.connection,
            )
            .await;
        assert!(matches!(automatic, Err(message) if message.contains("已不可选")));

        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        queue.set_task_notifications(true).unwrap();
        queue
            .enqueue(vec![hls.clone()], options(Mode::Video))
            .unwrap();
        queue.enqueue(vec![hls], options(Mode::Subs)).unwrap();
        let mut pack = options(Mode::Pack);
        pack.advanced.write_info_json = true;
        queue
            .enqueue(vec![analysis.items[1].clone()], pack)
            .unwrap();
        let direct = analysis.items[2].clone();
        let chosen_destination = dir.0.join("另存 音频");
        fs::create_dir(&chosen_destination).unwrap();
        queue
            .enqueue_to(
                vec![direct.clone()],
                options(Mode::Audio),
                &chosen_destination,
                false,
            )
            .unwrap();
        let mut clip = options(Mode::Video);
        clip.start = Some(1.0);
        clip.end = Some(4.0);
        queue.enqueue(vec![direct.clone()], clip).unwrap();
        let mut webm = options(Mode::Video);
        webm.container = "webm".into();
        queue.enqueue(vec![direct], webm).unwrap();
        let mut transcript = options(Mode::Subs);
        transcript.subtitle_format = "txt".into();
        transcript.subtitle_language = Some("@manual".into());
        queue
            .enqueue(vec![analysis.items[1].clone()], transcript)
            .unwrap();
        let mut caption_clip = options(Mode::Video);
        caption_clip.start = Some(1.0);
        caption_clip.end = Some(3.0);
        caption_clip.include_subtitles = true;
        caption_clip.subtitle_format = "srt".into();
        caption_clip.subtitle_tracks = vec![SubtitleChoice {
            id: "fr".into(),
            automatic: false,
        }];
        queue
            .enqueue(vec![analysis.items[1].clone()], caption_clip)
            .unwrap();
        assert!(queue
            .snapshot()
            .tasks
            .iter()
            .all(|task| task.status == Status::Waiting));
        drop(queue);

        let reopened = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        assert!(reopened.snapshot().paused);
        assert!(reopened.snapshot().task_notifications);
        assert!(reopened.take_task_notifications().is_empty());
        assert_eq!(reopened.snapshot().tasks.len(), 8);
        reopened.set_paused(false).unwrap();
        let results = wait_for_finished(&reopened).await;
        let mut outputs = Vec::new();
        for task in &results {
            assert_eq!(
                task.status,
                Status::Done,
                "{} {:?}",
                task.item.title,
                task.error
            );
            outputs.push(reopened.output_path(&task.id).unwrap());
        }
        let mut expected = crate::task_notifications::Summary::default();
        for _ in &results {
            expected.record(crate::task_notifications::Work::Download, true);
        }
        assert_eq!(reopened.take_task_notifications(), expected);
        assert_eq!(
            outputs[0].extension().and_then(|ext| ext.to_str()),
            Some("mp4")
        );
        assert!(fs::read_to_string(&outputs[1])
            .unwrap()
            .contains("QuickDownload test subtitle."));
        let subtitle_name = outputs[1].file_name().unwrap().to_str().unwrap();
        let (path, kind) =
            crate::output_inventory::review_file(&results[1], subtitle_name).unwrap();
        assert!(matches!(
            kind,
            crate::output_inventory::ReviewKind::Subtitle
        ));
        assert!(matches!(
            crate::output_inventory::subtitle_preview(&path).unwrap(),
            crate::output_inventory::Review::Subtitle { text, truncated: false, .. }
                if text.contains("QuickDownload test subtitle.")
        ));
        assert!(outputs[2].is_dir());
        let pack_extensions = fs::read_dir(&outputs[2])
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| {
                entry
                    .path()
                    .extension()
                    .map(|ext| ext.to_string_lossy().into_owned())
            })
            .collect::<Vec<_>>();
        for extension in ["mp4", "srt", "jpg", "description", "json"] {
            assert!(
                pack_extensions.iter().any(|actual| actual == extension),
                "{pack_extensions:?}"
            );
        }
        let pack_inventory =
            serde_json::to_value(crate::output_inventory::inventory(&results[2]).unwrap()).unwrap();
        let review_saved_file = |kind: &str| {
            let file = pack_inventory["files"]
                .as_array()
                .unwrap()
                .iter()
                .find(|file| file["review"] == kind)
                .unwrap();
            crate::output_inventory::review_file(&results[2], file["name"].as_str().unwrap())
                .unwrap()
                .0
        };
        let source_path = review_saved_file("source");
        let saved: serde_json::Value =
            serde_json::from_slice(&fs::read(&source_path).unwrap()).unwrap();
        let source =
            serde_json::to_value(crate::output_inventory::source_preview(&source_path).unwrap())
                .unwrap();
        assert_eq!(source["kind"], "source");
        assert!(saved["title"]
            .as_str()
            .unwrap()
            .starts_with("QuickDownload local fixture"));
        assert_eq!(source["title"], saved["title"]);
        assert_eq!(source["url"], format!("{base}/page.html"));
        assert_eq!(source["description"], "Local test video with two streams.");
        assert!(matches!(
            crate::output_inventory::description_preview(&review_saved_file("description")).unwrap(),
            crate::output_inventory::Review::Description { text, truncated: false }
                if text.trim() == "Local test video with two streams."
        ));
        assert_eq!(
            outputs[3].extension().and_then(|ext| ext.to_str()),
            Some("mp3")
        );
        assert!(outputs[3].starts_with(&chosen_destination));
        let ffprobe = tools.ffprobe_path().unwrap();
        let audio_info = crate::history_merge::inspect_output(&outputs[3], ffprobe)
            .await
            .unwrap();
        let audio_info = serde_json::to_value(audio_info).unwrap();
        assert_eq!(audio_info["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(audio_info["tracks"][0]["codec"], "mp3");
        assert!(outputs[4].starts_with(&settings.destination));
        assert_eq!(
            outputs[5].extension().and_then(|ext| ext.to_str()),
            Some("webm")
        );
        assert!(outputs[6].is_dir());
        let transcripts = fs::read_dir(&outputs[6])
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                assert!(path.extension().is_some_and(|ext| ext == "txt"));
                fs::read_to_string(path).unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(transcripts.len(), 2);
        assert!(transcripts
            .iter()
            .any(|text| text.trim() == "QuickDownload test subtitle."));
        assert!(transcripts
            .iter()
            .any(|text| text.trim() == "Sous-titres de test."));
        let ffprobe_name = format!("ffprobe{}", std::env::consts::EXE_SUFFIX);
        let bundled_probe = resources.join("tools").join(&ffprobe_name);
        let ffprobe = if bundled_probe.is_file() {
            bundled_probe
        } else {
            ffprobe_name.into()
        };
        let duration = |file: &Path| {
            let result = Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration",
                    "-of",
                    "default=noprint_wrappers=1:nokey=1",
                ])
                .arg(file)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8_lossy(&result.stdout)
                .trim()
                .parse::<f64>()
                .unwrap()
        };
        assert!((duration(&outputs[4]) - 3.0).abs() < 0.3, "clip failed");
        assert!(
            (duration(&outputs[7]) - 2.0).abs() < 0.3,
            "captioned clip failed"
        );
        let captioned =
            serde_json::to_value(crate::output_inventory::inventory(&results[7]).unwrap()).unwrap();
        let subtitles: Vec<_> = captioned["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "subtitle")
            .collect();
        assert_eq!(subtitles.len(), 1);
        let name = subtitles[0]["name"].as_str().unwrap();
        assert!(name.ends_with(".srt"));
        let (subtitle, _) = crate::output_inventory::review_file(
            &results[7],
            name,
        )
        .unwrap();
        let review =
            serde_json::to_value(crate::output_inventory::subtitle_preview(&subtitle).unwrap())
                .unwrap();
        assert_eq!(review["cues"].as_array().unwrap().len(), 1);
        assert_eq!(review["cues"][0]["text"], "Sous-titres de test.");
        assert_eq!(review["cues"][0]["startMillis"], 0);
        assert_eq!(review["cues"][0]["endMillis"], 1000);
        let streams = Command::new(&ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type",
                "-of",
                "csv=p=0",
            ])
            .arg(&outputs[0])
            .output()
            .unwrap();
        assert!(streams.status.success());
        let streams = String::from_utf8_lossy(&streams.stdout);
        assert!(
            streams.contains("video") && streams.contains("audio"),
            "{streams}"
        );

        drop(reopened);
        let history = Queue::open(&database, settings, tools).unwrap();
        assert!(history
            .snapshot()
            .tasks
            .iter()
            .all(|task| task.status == Status::Done));
        assert_eq!(history.output_path(&results[0].id).unwrap(), outputs[0]);

        if let (Ok(executable), Ok(model)) = (
            std::env::var("QD_WHISPER_TEST_CLI"),
            std::env::var("QD_WHISPER_TEST_MODEL"),
        ) {
            let mut settings = history.settings();
            settings.transcription = crate::transcription::TranscriptionSettings {
                executable: Some(executable),
                model: Some(model),
                language: crate::transcription::Language::En,
                ..Default::default()
            };
            history.save_settings(settings).unwrap();
            let voice = history
                .tools
                .analyze(
                    vec![format!("{base}/voice.mp3")],
                    &history.settings().connection,
                )
                .await
                .unwrap()
                .items;
            assert_eq!(voice.len(), 1);
            assert!(voice[0].subtitles.is_empty());
            let mut fallback = options(Mode::Subs);
            fallback.transcribe_fallback = true;
            fallback.subtitle_format = "txt".into();
            history.enqueue(voice, fallback).unwrap();
            let jobs = wait_for_finished(&history).await;
            let job = jobs.last().unwrap();
            assert_eq!(job.status, Status::Done, "{:?}", job.error);
            let path = history.output_path(&job.id).unwrap();
            let transcript = fs::read_to_string(&path)
                .unwrap()
                .to_lowercase()
                .replace('-', "");
            assert!(
                transcript.contains("subtitle") && transcript.contains("test"),
                "{transcript}"
            );
            assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        }
    });
}

#[test]
#[ignore = "requires the HTTP Range fixture server and bundled media tools"]
fn paused_transfer_continues_after_restart() {
    tauri::async_runtime::block_on(async {
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let resources =
            std::env::var_os("QD_TEST_RESOURCES").map_or_else(|| root.to_path_buf(), PathBuf::from);
        let tools = Tools::discover(&resources, root.join("cache"));
        let settings = Settings {
            destination: root.join("Downloads").to_str().unwrap().to_owned(),
            concurrency: 1,
            folder_by: Default::default(),
            connection: crate::connection::Connection {
                speed_limit_kib: Some(100),
                ..Default::default()
            },
            transcription: Default::default(),
        };
        let path = root.join("resume.sqlite3");
        let queue = Queue::open(&path, settings.clone(), tools.clone()).unwrap();
        let item = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &settings.connection)
            .await
            .unwrap()
            .items;
        queue.enqueue(item, options(Mode::Video)).unwrap();
        let task = queue.snapshot().tasks[0].clone();
        let stage = crate::engine::staging_dir(&task);
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let bytes = fs::read_dir(&stage)
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .filter(|entry| {
                        entry
                            .path()
                            .extension()
                            .is_some_and(|extension| extension == "part")
                    })
                    .filter_map(|entry| entry.metadata().ok())
                    .map(|entry| entry.len())
                    .sum::<u64>();
                if bytes >= 65536 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .expect("no partial download appeared");
        queue.action(&task.id, "pause").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while queue.has_workers() {
                tokio::time::sleep(Duration::from_millis(40)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(queue.snapshot().tasks[0].status, Status::Paused);
        drop(queue);

        let reopened = Queue::open(&path, settings, tools).unwrap();
        assert_eq!(reopened.snapshot().tasks[0].status, Status::Paused);
        let mut high_speed = reopened.settings();
        high_speed.connection.speed_limit_kib = None;
        reopened.save_settings(high_speed).unwrap();
        reopened.action(&task.id, "resume").unwrap();
        let jobs = wait_for_finished(&reopened).await;
        assert_eq!(jobs[0].status, Status::Done, "{:?}", jobs[0].error);
        assert!(
            reopened
                .output_path(&task.id)
                .unwrap()
                .metadata()
                .unwrap()
                .len()
                > 65536
        );
    });
}

#[test]
#[ignore = "requires bundled tools and local incompatible.mp4, compatible.mp4, and fallback.webm fixtures"]
fn editing_mp4_real_codec_selection_and_passthrough() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("bundled tool fixture"));
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let base =
            std::env::var("QD_EDIT_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44583".into());
        let items = tools
            .analyze(
                ["incompatible.mp4", "compatible.mp4", "fallback.webm"]
                    .iter()
                    .map(|filename| format!("{base}/{filename}"))
                    .collect(),
                &Default::default(),
            )
            .await
            .unwrap()
            .items;
        assert_eq!(items.len(), 3);
        let settings = Settings {
            destination: directory
                .path()
                .join("exports")
                .to_string_lossy()
                .into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let queue = Queue::open(&directory.path().join("queue.sqlite3"), settings, tools).unwrap();
        let plain = options(Mode::Video);
        let editing = DownloadOptions {
            edit_compatible_mp4: true,
            ..plain.clone()
        };
        let keep = DownloadOptions {
            keep_editing_source: true,
            ..editing.clone()
        };

        queue
            .enqueue(vec![items[0].clone()], plain.clone())
            .unwrap();
        queue.enqueue(vec![items[0].clone()], editing).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![items[0].clone()], keep.clone())
                .unwrap()
                .added,
            1
        );
        queue.enqueue(vec![items[1].clone()], plain).unwrap();
        queue
            .enqueue(vec![items[1].clone(), items[2].clone()], keep)
            .unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(
            tasks.len(),
            6,
            "plain, editing and editing with source preservation are distinct recipes"
        );
        let inspect = |path: &Path| {
            let check = std::process::Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "stream=codec_name,pix_fmt,profile",
                    "-of",
                    "json",
                ])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                check.status.success(),
                "{}",
                String::from_utf8_lossy(&check.stderr)
            );
            serde_json::from_slice::<serde_json::Value>(&check.stdout).unwrap()
        };
        let files = tasks
            .iter()
            .map(|task| {
                assert_eq!(
                    task.status,
                    Status::Done,
                    "{} {:?}",
                    task.item.title,
                    task.error
                );
                let path = queue.output_path(&task.id).unwrap();
                assert_eq!(path.extension().unwrap(), "mp4");
                path
            })
            .collect::<Vec<_>>();
        let regular = inspect(&files[0]);
        assert_eq!(regular["streams"][0]["codec_name"], "mpeg4");
        assert_eq!(regular["streams"][1]["codec_name"], "ac3");
        for path in [&files[1], &files[2], &files[4], &files[5]] {
            let compatible = inspect(path);
            assert_eq!(compatible["streams"][0]["codec_name"], "h264");
            assert_eq!(compatible["streams"][0]["pix_fmt"], "yuv420p");
            assert_eq!(compatible["streams"][1]["codec_name"], "aac");
            assert_eq!(compatible["streams"][1]["profile"], "LC");
        }
        let sources_folder = crate::output_inventory::EDITING_SOURCES;
        assert!(!files[1].parent().unwrap().join(sources_folder).exists());
        assert_eq!(fs::read(&files[3]).unwrap(), fs::read(&files[4]).unwrap());
        assert!(!files[4].parent().unwrap().join(sources_folder).exists());
        for index in [2, 5] {
            let task = &tasks[index];
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(task).unwrap()).unwrap();
            let entries = inventory["files"].as_array().unwrap();
            assert_eq!(entries.len(), 2, "{inventory}");
            assert_eq!(entries[0]["primary"], true);
            assert_eq!(entries[1]["primary"], false);
            assert_eq!(entries[1]["editingSource"], true);
            assert_eq!(entries[1]["review"], "media");
            let name = entries[1]["name"].as_str().unwrap();
            assert!(name.starts_with(&format!("{sources_folder}/")), "{name}");
            let (source, _) = crate::output_inventory::review_file(task, name).unwrap();
            assert_eq!(
                crate::output_inventory::playback_file(task)
                    .unwrap()
                    .as_deref(),
                Some(files[index].as_path())
            );
            if index == 2 {
                assert_eq!(fs::read(&source).unwrap(), fs::read(&files[0]).unwrap());
            } else {
                assert_eq!(source.extension().unwrap(), "mkv");
                assert_ne!(inspect(&source)["streams"][0]["codec_name"], "h264");
            }
        }
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and ffmpeg plus the media fixture server"]
fn prores_mov_preview_and_exports_keep_tracks_and_clip_timing() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let settings = Settings {
            destination: directory.path().join("exports").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let result = tools
            .analyze(
                ["page.html", "master-multi-audio.m3u8", "hdr-tagged.mp4"]
                    .map(|name| format!("{base}/{name}"))
                    .to_vec(),
                &settings.connection,
            )
            .await
            .unwrap();
        let [media, split, hdr] = result.items.as_slice() else {
            panic!("{:?}", result.warnings)
        };
        let mut movie = options(Mode::Video);
        movie.container = "mov".into();
        let mut captions = movie.clone();
        captions.advanced.embed_subtitles = true;
        captions.subtitle_tracks = ["en", "fr"]
            .map(|id| SubtitleChoice {
                id: id.into(),
                automatic: false,
            })
            .to_vec();
        let mut tracks = movie.clone();
        tracks.advanced.format_selector = Some("1200+audio-English+audio-French".into());
        tracks.advanced.audio_multistreams = true;
        tracks.advanced.embed_metadata = true;
        let mut clip = options(Mode::Pack);
        clip.container.clone_from(&movie.container);
        clip.keep_editing_source = true;
        clip.start = Some(0.2);
        clip.end = Some(1.5);
        clip.pack_cover = false;
        clip.pack_description = false;
        clip.pack_audio = true;
        clip.audio_format = "wav".into();
        let plan = tools
            .simulate_download_plan(
                vec![media.clone()],
                DownloadOptions {
                    keep_editing_source: true,
                    ..captions.clone()
                },
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let plan = serde_json::to_value(plan).unwrap();
        assert!(
            plan["rows"][0]["files"][0]["name"]
                .as_str()
                .unwrap()
                .ends_with(".mov"),
            "{plan}"
        );
        assert!(plan["rows"][0]["processing"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("keepEditingSource")));

        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        for (item, config) in [
            (media, captions),
            (split, tracks),
            (media, clip),
            (hdr, movie),
        ] {
            assert_eq!(queue.enqueue(vec![item.clone()], config).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 4);
        for task in &tasks[..3] {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
        }
        let inspect = |path: &Path| {
            let command = Command::new(ffprobe)
                .args(["-v", "error", "-show_entries", "format=duration:format_tags=major_brand:stream=codec_type,codec_name,pix_fmt,profile,sample_rate,codec_tag_string", "-of", "json"])
                .arg(path).output().unwrap();
            assert!(command.status.success(), "{:?}", command.stderr);
            let result: serde_json::Value = serde_json::from_slice(&command.stdout).unwrap();
            assert_eq!(
                result["format"]["tags"]["major_brand"]
                    .as_str()
                    .unwrap()
                    .trim(),
                "qt"
            );
            assert_eq!(result["streams"][0]["codec_name"], "prores");
            assert_eq!(result["streams"][0]["profile"], "LT");
            assert_eq!(result["streams"][0]["codec_tag_string"], "apcs");
            assert_eq!(result["streams"][0]["pix_fmt"], "yuv422p10le");
            for track in result["streams"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|track| track["codec_type"] == "audio")
            {
                assert_eq!(track["codec_name"], "pcm_s24le");
                assert_eq!(track["sample_rate"], "48000");
            }
            result
        };
        let embedded = queue.output_path(&tasks[0].id).unwrap();
        let checked = inspect(&embedded);
        assert_eq!(checked["streams"][1]["codec_type"], "audio");
        assert_eq!(checked["streams"][2]["codec_name"], "mov_text");
        assert_eq!(checked["streams"][3]["codec_name"], "mov_text");
        let multi = inspect(&queue.output_path(&tasks[1].id).unwrap());
        assert_eq!(multi["streams"].as_array().unwrap().len(), 3);
        assert!(multi["streams"].as_array().unwrap()[1..]
            .iter()
            .all(|track| track["codec_type"] == "audio"));
        let pack = queue.output_path(&tasks[2].id).unwrap();
        let entries: Vec<_> = fs::read_dir(&pack)
            .unwrap()
            .map(|row| row.unwrap().path())
            .collect();
        let find = |extension: &str| {
            entries
                .iter()
                .find(|path| path.extension().is_some_and(|ext| ext == extension))
        };
        let clipped = inspect(find("mov").unwrap());
        let seconds = clipped["format"]["duration"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!((seconds - 1.3).abs() < 0.12, "{clipped}");
        assert!(find("wav").is_some());
        assert!(find("srt").is_some());
        assert!(find("mkv").is_none());
        let retained = fs::read_dir(pack.join(crate::output_inventory::EDITING_SOURCES))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(retained.len(), 1);
        let source_options = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration:stream=codec_name",
                "-of",
                "json",
            ])
            .arg(&retained[0])
            .output()
            .unwrap();
        assert!(source_options.status.success());
        let source_details: serde_json::Value =
            serde_json::from_slice(&source_options.stdout).unwrap();
        let source_seconds = source_details["format"]["duration"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert!((source_seconds - 1.3).abs() < 0.12, "{source_details}");
        assert_ne!(source_details["streams"][0]["codec_name"], "prores");
        assert_eq!(tasks[3].status, Status::Failed);
        assert_eq!(
            tasks[3].error.as_deref(),
            Some(crate::editing_video::PRORES_COLOR)
        );
        assert!(queue.output_path(&tasks[3].id).is_err());

        let original = fs::read(&embedded).unwrap();
        let (_sender, mut cancelled) = tokio::sync::watch::channel(false);
        crate::editing_video::normalize(
            embedded.parent().unwrap(),
            vec![embedded.clone()],
            crate::editing_video::NormalizeOptions {
                target: crate::editing_video::Target::ProResMov,
                split_chapters: false,
                retain_inputs: false,
                keep_source: true,
                preserve_server_time: false,
            },
            ffmpeg,
            ffprobe,
            &mut cancelled,
        )
        .await
        .unwrap();
        assert_eq!(fs::read(&embedded).unwrap(), original);
        assert!(!embedded
            .parent()
            .unwrap()
            .join(crate::output_inventory::EDITING_SOURCES)
            .exists());
    });
}

#[test]
#[ignore = "requires bundled yt-dlp and ffmpeg plus the media fixture server"]
fn multi_clip_numbering_preserves_subtitles_cover_and_archive_state() {
    use crate::{
        clips::{ClipRange, LinkTime},
        engine::staging_dir,
        output_inventory,
    };
    use tokio::sync::watch;

    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| temp.path().to_owned(), PathBuf::from);
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let source = format!("{base}/page.html");
        let output_dir = temp.path().join("exports");
        let settings = Settings {
            destination: output_dir.to_string_lossy().into_owned(),
            concurrency: 1,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let database = temp.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let first = format!("{source}#t=1.75,2.8");
        let second = format!("{source}#t=npt:00:00.1,00:00.5");
        let result = tools
            .analyze_links(
                vec![first.clone(), second, first, source.clone()],
                None,
                &settings.connection,
                None,
            )
            .await
            .unwrap();
        assert!(result.failures.is_empty(), "{:?}", result.result.warnings);
        assert_eq!(result.item_positions, [1]);
        let [item] = result.result.items.try_into().unwrap();
        assert_eq!(item.url, source);
        assert_eq!(
            item.link_times,
            [
                LinkTime {
                    start: 1.75,
                    end: Some(2.8)
                },
                LinkTime {
                    start: 0.1,
                    end: Some(0.5)
                },
            ]
        );

        let archive = temp.path().join("native.archive");
        let record = Command::new(tools.yt_dlp_path().unwrap())
            .args([
                "--ignore-config",
                "--no-plugin-dirs",
                "--skip-download",
                "--force-write-archive",
                "--download-archive",
            ])
            .arg(&archive)
            .args(["--", &source])
            .output()
            .unwrap();
        assert!(
            record.status.success(),
            "{}",
            String::from_utf8_lossy(&record.stderr)
        );
        queue.import_archive(&archive).unwrap();
        queue.set_archive_skipping(true).unwrap();

        let clips = item
            .link_times
            .iter()
            .map(|time| ClipRange {
                start: time.start,
                end: time.end.unwrap(),
            })
            .collect::<Vec<_>>();
        let mut config = options(Mode::Pack);
        config.clips.clone_from(&clips);
        config.edit_compatible_mp4 = true;
        config.subtitle_language = Some("en".into());
        queue
            .enqueue(vec![item.clone()], options(Mode::Video))
            .unwrap();
        queue.enqueue(vec![item], config).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Archived, "{:?}", tasks[0].error);
        let clipped = &tasks[1];
        assert_eq!(clipped.status, Status::Done, "{:?}", clipped.error);
        assert_eq!(clipped.options.clips, clips);
        assert_eq!(queue.archive_info().unwrap().count, 1);

        let destination = queue.output_path(&clipped.id).unwrap();
        assert!(destination.is_dir());
        let inventory =
            serde_json::to_value(output_inventory::inventory(clipped).unwrap()).unwrap();
        let names = inventory["files"].as_array().unwrap();
        let file = |suffix: &str| {
            let name = names
                .iter()
                .filter_map(|file| file["name"].as_str())
                .find(|name| name.ends_with(suffix))
                .unwrap_or_else(|| panic!("missing {suffix}: {names:?}"));
            destination.join(name)
        };
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let ffprobe = if ffprobe.is_file() {
            ffprobe
        } else {
            "ffprobe".into()
        };
        let probe_clip = |path: &Path, duration: f64| {
            let measured = Command::new(&ffprobe)
                .args([
                    "-v",
                    "error",
                    "-show_entries",
                    "format=duration:stream=codec_name",
                    "-of",
                    "json",
                ])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                measured.status.success(),
                "{}",
                String::from_utf8_lossy(&measured.stderr)
            );
            let measured: serde_json::Value = serde_json::from_slice(&measured.stdout).unwrap();
            let actual = measured["format"]["duration"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!(
                (actual - duration).abs() < 0.12,
                "expected {duration}, got {actual}: {path:?}"
            );
            assert_eq!(measured["streams"][0]["codec_name"], "h264");
            assert_eq!(measured["streams"][1]["codec_name"], "aac");
        };
        for (index, cue_end, duration) in [(1, "00:00:00,250", 1.05f64), (2, "00:00:00,400", 0.4)] {
            let suffix = format!("-片段{index:03}");
            let subtitle = fs::read_to_string(file(&format!("{suffix}.en.srt"))).unwrap();
            assert!(
                subtitle.contains(&format!("00:00:00,000 --> {cue_end}")),
                "{subtitle}"
            );
            assert!(subtitle.contains("QuickDownload test subtitle."));
            assert!(file(&format!("{suffix}.jpg")).is_file());
            probe_clip(&file(&format!("{suffix}.mp4")), duration);
        }
        assert!(!destination.join(".quickdownload-clip-subs").exists());
        assert!(!destination.join(".quickdownload-clip-work").exists());
        drop(queue);
        let persisted = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        assert_eq!(persisted.snapshot().tasks[1].options.clips, clips);
        assert_eq!(
            persisted.snapshot().tasks[1].item.link_times,
            clipped.item.link_times
        );

        let mut replay = clipped.clone();
        replay.id = Uuid::new_v4().to_string();
        replay.status = Status::Waiting;
        let directory = staging_dir(&replay);
        let capture = || {
            let mut files = fs::read_dir(&directory)
                .unwrap()
                .map(|file| file.unwrap())
                .filter(|file| file.file_type().unwrap().is_file())
                .filter_map(|file| {
                    let name = file.file_name().into_string().unwrap();
                    if name.ends_with(".srt") {
                        Some((name, fs::read_to_string(file.path()).unwrap()))
                    } else if name.ends_with("-片段001.mp4") {
                        probe_clip(&file.path(), 1.05);
                        Some((name, String::new()))
                    } else if name.ends_with("-片段002.mp4") {
                        probe_clip(&file.path(), 0.4);
                        Some((name, String::new()))
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            files.sort_by(|left, right| left.0.cmp(&right.0));
            files
        };
        let (_cancel, cancel) = watch::channel(false);
        let (_finish, finish) = watch::channel(false);
        tools
            .download(
                &replay,
                &settings,
                cancel.clone(),
                finish.clone(),
                None,
                |_| {},
            )
            .await
            .unwrap();
        let first = capture();
        tools
            .download(&replay, &settings, cancel, finish, None, |_| {})
            .await
            .unwrap();
        let retried = capture();
        assert_eq!(first.len(), 4);
        assert_eq!(
            first, retried,
            "restarted clips and their subtitles must be idempotent"
        );
    });
}

#[test]
#[ignore = "requires bundled audio components and the local media fixture"]
fn expanded_audio_formats_publish_their_real_codecs_and_containers() {
    use crate::{advanced::ThumbnailSelection, audio_loudness::Target};

    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = std::env::var_os("QD_TEST_RESOURCES")
            .map_or_else(|| temp.path().to_owned(), PathBuf::from);
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: temp.path().join("exports").to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let item = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let queue = Queue::open(
            &temp.path().join("audio.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();

        let formats = [
            ("aac", "aac", "aac", "aac", false),
            ("alac", "m4a", "alac", "m4a", true),
            ("vorbis", "ogg", "vorbis", "ogg", true),
            ("aiff", "aiff", "pcm_s16be", "aiff", false),
            ("best", "m4a", "aac", "m4a", false),
            ("m4a", "m4a", "aac", "m4a", false),
            ("mp3", "mp3", "mp3", "mp3", false),
            ("opus", "opus", "opus", "ogg", false),
            ("flac", "flac", "flac", "flac", false),
            ("wav", "wav", "pcm_s16le", "wav", false),
        ];
        let custom_title = r"素材: 100% %(id)s \入库\";
        let tags = |format: &str| crate::media_tags::MediaTags {
            title: Some(custom_title.into()),
            artist: Some("--元数据作者: А".into()),
            album: Some("剪辑素材".into()),
            album_artist: (format != "wav").then_some("采访组".into()),
            genre: Some("纪录片".into()),
            date: Some("2024".into()),
            track: Some("17".into()),
        };
        let cases = [false, true]
            .into_iter()
            .flat_map(|normalize| {
                formats
                    .into_iter()
                    .filter(move |(format, _, _, _, _)| !normalize || *format != "best")
                    .map(move |format| (format, normalize))
            })
            .collect::<Vec<_>>();
        let mut planned_name = None;
        for ((format, _, _, _, embed_cover), normalize) in &cases {
            let mut preset = options(Mode::Audio);
            preset.audio_format = (*format).to_owned();
            preset.advanced.embed_cover = *embed_cover;
            preset.advanced.embed_metadata = true;
            if *format != "best" {
                preset.advanced.media_tags = Some(tags(format));
            }
            if *normalize {
                preset.audio_loudness = Some(Target::Podcast);
                if *format == "vorbis" {
                    preset.audio_quality = Some(5);
                    preset.advanced.thumbnail_selection = Some(ThumbnailSelection::Best);
                    preset.advanced.write_description = true;
                    preset.advanced.write_info_json = true;
                    let plan = tools
                        .simulate_download_plan(
                            vec![item.clone()],
                            preset.clone(),
                            settings.connection.clone(),
                            None,
                        )
                        .await
                        .unwrap();
                    let plan = serde_json::to_value(plan).unwrap();
                    assert_eq!(plan["rows"][0]["processing"][0], "normalizeAudio", "{plan}");
                    assert_eq!(plan["rows"][0]["processing"][1], "audioEncode", "{plan}");
                    planned_name = plan["rows"][0]["files"][0]["name"]
                        .as_str()
                        .map(str::to_owned);
                    assert!(planned_name.is_some(), "{plan}");
                }
            }
            queue.enqueue(vec![item.clone()], preset).unwrap();
        }
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), cases.len());
        let ffmpeg = tools.ffmpeg_tools().unwrap().0;
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let ffprobe = if ffprobe.is_file() {
            ffprobe
        } else {
            "ffprobe".into()
        };
        for (task, ((format, extension, codec, container, embed_cover), normalize)) in
            tasks.iter().zip(cases)
        {
            assert_eq!(task.options.audio_format, format);
            assert_eq!(task.status, Status::Done, "{format}: {:?}", task.error);
            let path = queue.output_path(&task.id).unwrap();
            assert_eq!(
                path.extension().and_then(|extension| extension.to_str()),
                Some(extension)
            );
            let output = Command::new(&ffprobe)
                .args(["-v", "error", "-show_entries",
                    "format=format_name:format_tags=title:stream=codec_type,codec_name,sample_rate:stream_disposition=attached_pic:stream_tags=title",
                    "-of", "json"])
                .arg(&path).output().unwrap();
            assert!(
                output.status.success(),
                "{format}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let media: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(media["format"]["format_name"]
                .as_str()
                .unwrap()
                .split(',')
                .any(|format| format == container));
            let streams = media["streams"].as_array().unwrap();
            let audio = streams
                .iter()
                .find(|stream| stream["codec_type"] == "audio")
                .unwrap();
            let title = media["format"]["tags"]["title"]
                .as_str()
                .or_else(|| audio["tags"]["title"].as_str())
                .or_else(|| audio["tags"]["TITLE"].as_str());
            assert!(
                title.is_some_and(|title| !title.is_empty()),
                "{format}: {media}"
            );
            assert_eq!(audio["codec_name"], codec, "{format}: {media}");
            if normalize {
                assert_eq!(audio["sample_rate"], "48000", "{format}: {media}");
                let measured = Command::new(ffmpeg)
                    .args(["-v", "info", "-nostats", "-i"])
                    .arg(&path)
                    .args(["-af", "loudnorm=print_format=json", "-f", "null", "-"])
                    .output()
                    .unwrap();
                assert!(measured.status.success(), "{format}");
                let report = String::from_utf8_lossy(&measured.stderr);
                let tail = report
                    .rsplit_once('{')
                    .unwrap()
                    .1
                    .split_once('}')
                    .unwrap()
                    .0;
                let values: serde_json::Value =
                    serde_json::from_str(&format!("{{{tail}}}")).unwrap();
                let lufs = values["input_i"].as_str().unwrap().parse::<f64>().unwrap();
                let peak = values["input_tp"].as_str().unwrap().parse::<f64>().unwrap();
                assert!(
                    (lufs + 16.0).abs() < 0.65 && peak <= -1.5,
                    "{format}: {values}"
                );
                let folder = path.parent().unwrap();
                let files: Vec<_> = fs::read_dir(folder)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                    .collect();
                assert!(
                    files.iter().all(|name| !name.contains(".qd-audio-src")
                        && !name.contains(".quickdownload-normalizing-audio")),
                    "{files:?}"
                );
                if format == "vorbis" {
                    assert_eq!(
                        path.file_name().and_then(|name| name.to_str()),
                        planned_name.as_deref()
                    );
                    let stem = path.file_stem().unwrap().to_string_lossy();
                    for suffix in ["jpg", "description", "info.json"] {
                        assert!(files.contains(&format!("{stem}.{suffix}")), "{files:?}");
                    }
                }
            }
            let review = crate::history_merge::inspect_output(&path, &ffprobe)
                .await
                .unwrap();
            let review = serde_json::to_value(review).unwrap();
            assert_eq!(
                review["tracks"].as_array().unwrap().len(),
                1,
                "{format}: {review}"
            );
            assert_eq!(review["tracks"][0]["kind"], "audio");
            assert_eq!(review["tracks"][0]["codec"], codec);
            assert_eq!(
                streams
                    .iter()
                    .any(|stream| stream["disposition"]["attached_pic"] == 1),
                embed_cover
            );
            assert!(streams.iter().all(|stream| stream["codec_type"] != "video"
                || stream["disposition"]["attached_pic"] == 1));
            if format == "best" {
                assert_eq!(task.media_files.len(), 1);
                assert!(task.media_files[0].ends_with(".m4a"));
            } else {
                assert_eq!(title, Some(custom_title));
                assert_eq!(
                    review["tags"],
                    serde_json::to_value(tags(format)).unwrap(),
                    "{format}"
                );
            }
            let inventory =
                serde_json::to_value(crate::output_inventory::inventory(task).unwrap()).unwrap();
            assert!(inventory["files"]
                .as_array()
                .unwrap()
                .iter()
                .any(|file| file["kind"] == "audio" && file["primary"] == true));
        }
        for format in ["aac", "aiff", "best"] {
            let mut options = options(Mode::Audio);
            options.audio_format = format.to_owned();
            options.advanced.embed_cover = true;
            assert!(options.validate().is_err());
        }
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn audio_clips_match_source_samples_and_keep_each_recipe_separate() {
    use crate::{audio_loudness::Target, clips::ClipRange};
    use serde_json::Value;

    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("exports").to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let source_url = format!("{base}/original.wav");
        let items = tools
            .analyze(
                vec![source_url.clone(), format!("{base}/page.html")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items;
        let [wave, video] = items.as_slice() else {
            panic!("expected WAV and muxed fixtures");
        };
        let mut precise = options(Mode::Audio);
        precise.audio_format = "wav".into();
        precise.clips = vec![
            ClipRange {
                start: 7.314,
                end: 8.729,
            },
            ClipRange {
                start: 1.124,
                end: 3.609,
            },
        ];
        let simulated = tools
            .simulate_download_plan(
                vec![wave.clone()],
                precise.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let simulated = serde_json::to_value(simulated).unwrap();
        let row = &simulated["rows"][0];
        let files = row["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "{row}");
        for step in ["preciseClip", "audioEncode"] {
            assert!(row["processing"]
                .as_array()
                .unwrap()
                .iter()
                .any(|value| value == step));
        }

        let queue =
            Queue::open(&root.path().join("audio.sqlite3"), settings, tools.clone()).unwrap();
        queue.set_archive_skipping(true).unwrap();
        queue.set_paused(true).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![wave.clone()], precise.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![wave.clone()], precise.clone())
                .unwrap()
                .added,
            0
        );
        let mut changed = precise.clone();
        changed.clips.truncate(1);
        assert_eq!(queue.enqueue(vec![wave.clone()], changed).unwrap().added, 1);

        let mut fast = options(Mode::Audio);
        fast.audio_format = "original".into();
        fast.clips = vec![ClipRange {
            start: 2.250,
            end: 4.750,
        }];
        assert!(fast.validate().is_err());
        fast.fast_clip = true;
        assert_eq!(queue.enqueue(vec![video.clone()], fast).unwrap().added, 1);
        let mut normalized = options(Mode::Audio);
        normalized.audio_format = "m4a".into();
        normalized.clips = vec![ClipRange {
            start: 5.743,
            end: 7.994,
        }];
        normalized.audio_loudness = Some(Target::Podcast);
        normalized.advanced.embed_cover = true;
        normalized.advanced.embed_metadata = true;
        assert_eq!(
            queue
                .enqueue(vec![video.clone()], normalized)
                .unwrap()
                .added,
            1
        );
        queue.set_paused(false).unwrap();

        let tasks = wait_for_finished(&queue).await;
        for task in &tasks {
            assert_eq!(
                task.status,
                Status::Done,
                "{:?}: {:?} ({:?})",
                task.options,
                task.error,
                task.diagnostics
            );
        }
        assert!(queue.archive_entries().unwrap().is_empty());
        assert_eq!(tasks[0].media_files.len(), 2);
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let folder = queue.output_path(&tasks[0].id).unwrap();
        let audio_bytes = |input: &str, filter: Option<String>| {
            let mut command = Command::new(ffmpeg);
            command.args(["-v", "error", "-i", input]);
            if let Some(filter) = filter {
                command.args(["-af", &filter]);
            }
            let result = command
                .args(["-f", "s16le", "-c:a", "pcm_s16le", "-"])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        };
        for ((actual, expected), range) in tasks[0].media_files.iter().zip(files).zip(precise.clips)
        {
            assert_eq!(expected["name"], actual.as_str());
            let expected = audio_bytes(
                &source_url,
                Some(format!("atrim=start={}:end={}", range.start, range.end)),
            );
            let actual = audio_bytes(folder.join(actual).to_str().unwrap(), None);
            // Absolute start/end and relative duration can round by one PCM sample.
            assert!(actual.len().abs_diff(expected.len()) <= 2);
            // FFmpeg input seeking and the atrim filter can round the start differently.
            let same_samples =
                [(0, 0), (0, 2), (2, 0)]
                    .into_iter()
                    .any(|(actual_start, expected_start)| {
                        let actual = &actual[actual_start..];
                        let expected = &expected[expected_start..];
                        let shared = actual.len().min(expected.len());
                        actual[..shared] == expected[..shared]
                    });
            assert!(
                same_samples,
                "precise clip differs from the selected source samples for {range:?}"
            );
        }
        for (task, expected_duration, keep_cover) in
            [(&tasks[2], 2.5, false), (&tasks[3], 2.251, true)]
        {
            let path = queue.output_path(&task.id).unwrap();
            let media = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-of",
                    "json",
                    "-show_streams",
                    "-show_format",
                ])
                .arg(path)
                .output()
                .unwrap();
            assert!(media.status.success());
            let media: Value = serde_json::from_slice(&media.stdout).unwrap();
            let duration = media["format"]["duration"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!((duration - expected_duration).abs() < 0.06, "{media}");
            let streams = media["streams"].as_array().unwrap();
            let audio = streams
                .iter()
                .find(|stream| stream["codec_type"] == "audio")
                .unwrap();
            assert_eq!(audio["codec_name"], "aac");
            assert_eq!(
                audio["sample_rate"],
                if keep_cover { "48000" } else { "44100" }
            );
            assert!(streams.iter().all(|stream| stream["codec_type"] == "audio"
                || stream["disposition"]["attached_pic"] == 1));
            assert_eq!(
                streams
                    .iter()
                    .any(|stream| stream["disposition"]["attached_pic"] == 1),
                keep_cover
            );
        }
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn audio_vbr_downloads_use_selected_quality_and_restore_it_after_restart() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("exports").to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let item = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let database = root.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut recipe = options(Mode::Audio);
        recipe.audio_quality = Some(0);
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        recipe.bitrate = 320;
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .skipped
                .len(),
            1
        );
        recipe.audio_quality = Some(10);
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        recipe.audio_quality = None;
        assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);

        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 3);
        assert!(
            tasks.iter().all(|task| task.status == Status::Done),
            "{:?}",
            tasks.iter().map(|t| &t.error).collect::<Vec<_>>()
        );
        let files: Vec<_> = tasks
            .iter()
            .map(|task| queue.output_path(&task.id).unwrap())
            .collect();
        let sizes: Vec<_> = files
            .iter()
            .map(|file| std::fs::metadata(file).unwrap().len())
            .collect();
        assert!(sizes[0] > sizes[1] && sizes[2] > sizes[1], "{sizes:?}");
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        for path in files {
            let output = crate::history_merge::inspect_output(&path, ffprobe)
                .await
                .unwrap();
            let spec = serde_json::to_value(output).unwrap();
            assert_eq!(spec["tracks"][0]["codec"], "mp3");
        }
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(
            queue
                .snapshot()
                .tasks
                .iter()
                .map(|task| task.options.audio_quality)
                .collect::<Vec<_>>(),
            vec![Some(0), Some(10), None]
        );
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn removes_download_segments_and_realigns_subtitles_and_pack_audio() {
    use crate::clips::ClipRange;
    use tokio::sync::watch;
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let settings = Settings {
            destination: root.path().join("exports").to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/segment-removal.m3u8")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(item.duration, Some(12.0));
        let database = root.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut recipe = options(Mode::Pack);
        recipe.pack_video = true;
        recipe.pack_audio = true;
        recipe.audio_format = "wav".into();
        recipe.pack_subtitles = true;
        recipe.subtitle_language = Some("en".into());
        recipe.advanced.embed_subtitles = true;
        recipe.remove_ranges = vec![
            ClipRange {
                start: 7.0,
                end: 9.0,
            },
            ClipRange {
                start: 2.0,
                end: 4.0,
            },
            ClipRange {
                start: 3.0,
                end: 5.0,
            },
        ];
        let simulated = tools
            .simulate_download_plan(
                vec![item.clone()],
                recipe.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let details = serde_json::to_value(simulated).unwrap();
        assert!(
            details["rows"][0]["processing"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("removeSegments")),
            "{details}"
        );
        assert!(!crate::archive::eligible_media(&recipe, &item));
        queue.enqueue(vec![item.clone()], recipe.clone()).unwrap();
        let mut equivalent = recipe.clone();
        equivalent.remove_ranges = vec![
            ClipRange {
                start: 2.0,
                end: 5.0,
            },
            ClipRange {
                start: 7.0,
                end: 9.0,
            },
        ];
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], equivalent)
                .unwrap()
                .skipped
                .len(),
            1
        );
        let mut invalid = recipe.clone();
        invalid.remove_ranges = vec![ClipRange {
            start: 0.0,
            end: 12.0,
        }];
        queue.enqueue(vec![item], invalid).unwrap();
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks[0].status, Status::Done, "{:?}", tasks[0].error);
        assert_eq!(tasks[1].status, Status::Failed, "{:?}", tasks[1].error);
        assert!(
            tasks[1].error.as_deref().unwrap().contains("至少保留一段"),
            "{:?}",
            tasks[1].error
        );
        assert!(tasks[1].output_path.is_none());
        let output = queue.output_path(&tasks[0].id).unwrap();
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let originals = &tasks[0].media_files;
        assert_eq!(originals.len(), 1);
        let video = crate::history_merge::inspect_output(&output.join(&originals[0]), ffprobe)
            .await
            .unwrap();
        assert!(
            (video.duration.unwrap() - 7.0).abs() <= 0.15,
            "{:?}",
            video.duration
        );
        assert!(video.tracks.iter().any(|track| track.kind == "audio"));
        assert!(video.tracks.iter().any(|track| track.kind == "subtitle"));
        let audio =
            crate::history_merge::inspect_output(&output.join(&tasks[0].audio_files[0]), ffprobe)
                .await
                .unwrap();
        assert!(
            (audio.duration.unwrap() - video.duration.unwrap()).abs() <= 0.30,
            "{:?}",
            audio.duration
        );
        let subtitles = std::fs::read_dir(&output)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| entry.path().extension().is_some_and(|ext| ext == "srt"))
            .unwrap()
            .path();
        let text = std::fs::read_to_string(subtitles).unwrap();
        assert!(
            text.contains("00:00:00,250 --> 00:00:01,250\nKeep opening."),
            "{text}"
        );
        assert!(
            text.contains("00:00:05,250 --> 00:00:06,000\nKeep ending."),
            "{text}"
        );
        assert!(!text.contains("Remove this cue."), "{text}");
        let staging = crate::engine::staging_dir(&tasks[0]);
        let checkpoint = staging.join(crate::segment_removal::CHECKPOINT);
        let (_cancel, cancel) = watch::channel(false);
        let (_finish, finish) = watch::channel(false);
        // Repeat after a completed postprocess that has yet to be published.
        for _ in 0..2 {
            let result = tools
                .download(
                    &tasks[0],
                    &settings,
                    cancel.clone(),
                    finish.clone(),
                    None,
                    |_| {},
                )
                .await
                .unwrap();
            assert!(checkpoint.is_file());
            let artifacts = result.artifacts().unwrap();
            let media = crate::history_merge::inspect_output(
                &staging.join(&artifacts.media_files[0]),
                ffprobe,
            )
            .await
            .unwrap();
            assert!((media.duration.unwrap() - 7.0).abs() <= 0.15);
        }
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.snapshot().tasks[0].options.remove_ranges.len(), 3);
        assert_eq!(queue.output_path(&tasks[0].id).unwrap(), output);
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn collection_tags_follow_original_positions_in_the_plan_and_finished_media() {
    use crate::{media_tags::MediaTags, playlist::PlaylistRange};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let cookie_file = directory.path().join("cookies.txt");
        fs::write(&cookie_file, "# Netscape HTTP Cookie File\n127.0.0.1\tFALSE\t/\tFALSE\t0\tplaylist_fixture\tallowed\n").unwrap();
        let settings = Settings {
            destination: directory
                .path()
                .join("outputs")
                .to_string_lossy()
                .into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                cookie_file: Some(cookie_file.to_string_lossy().into_owned()),
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let page = tools
            .analyze_playlist_page(
                &format!("{base}/playlist.html"),
                PlaylistRange::new(7, 9).unwrap(),
                &settings.connection,
            )
            .await
            .unwrap();
        let mut entries = page.result.items;
        let mut ninth = entries.pop().unwrap();
        let seventh = entries.remove(0);
        assert_eq!(
            (ninth.source_index, seventh.source_index),
            (Some(9), Some(7))
        );
        let literal = r"课程: 100% %(title)s \专题\";
        ninth.playlist_title = Some(literal.into());
        let assigned_album = seventh.playlist_title.clone().unwrap();
        let direct = tools
            .analyze(vec![format!("{base}/fixture.mp4")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        assert!(direct.playlist_title.is_none());

        let mut recipe = options(Mode::Audio);
        recipe.audio_format = "m4a".into();
        recipe.advanced.embed_metadata = true;
        recipe.advanced.tag_by_collection = true;
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let items = vec![ninth.clone(), seventh.clone(), direct];
        let preview = queue
            .preview_enqueue(items.clone(), recipe.clone(), None, None)
            .unwrap();
        let preview = serde_json::to_value(preview).unwrap();
        assert_eq!(
            preview["rows"][0]["mediaTags"],
            serde_json::json!({"album": literal, "track": "9"})
        );
        assert_eq!(
            preview["rows"][1]["mediaTags"],
            serde_json::json!({"album": assigned_album, "track": "7"})
        );
        assert!(preview["rows"][2]["mediaTags"].is_null());
        assert_eq!(queue.enqueue(items, recipe.clone()).unwrap().added, 3);

        let mut clipped = recipe.clone();
        clipped.start = Some(1.0);
        clipped.end = Some(4.0);
        clipped.audio_loudness = Some(crate::audio_loudness::Target::Podcast);
        clipped.advanced.media_tags = Some(MediaTags {
            album: Some("自定义专辑".into()),
            ..Default::default()
        });
        assert_eq!(
            queue.enqueue(vec![ninth.clone()], clipped).unwrap().added,
            1
        );
        let mut video = options(Mode::Video);
        video.edit_compatible_mp4 = true;
        video.advanced.embed_metadata = true;
        video.advanced.tag_by_collection = true;
        video.advanced.media_tags = Some(MediaTags {
            track: Some("00042".into()),
            ..Default::default()
        });
        assert_eq!(
            queue.enqueue(vec![seventh.clone()], video).unwrap().added,
            1
        );
        assert_eq!(
            queue
                .enqueue(vec![ninth.clone()], recipe.clone())
                .unwrap()
                .added,
            0
        );
        drop(queue);

        let queue = Queue::open(&database, settings, tools.clone()).unwrap();
        queue.set_paused(false).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished.len(), 5);
        let mut tags = Vec::new();
        for task in &finished {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let output = queue.output_path(&task.id).unwrap();
            let review =
                crate::history_merge::inspect_output(&output, tools.ffprobe_path().unwrap())
                    .await
                    .unwrap();
            tags.push(serde_json::to_value(review).unwrap()["tags"].clone());
        }
        assert_eq!(tags[0]["album"], literal);
        assert_eq!(tags[0]["track"], "9");
        assert_eq!(tags[1]["album"], assigned_album);
        assert_eq!(tags[1]["track"], "7");
        assert!(tags[2]["track"].is_null());
        assert_eq!(tags[3]["album"], "自定义专辑");
        assert_eq!(tags[3]["track"], "9");
        assert_eq!(tags[4]["album"], assigned_album);
        assert_eq!(tags[4]["track"], "42");
        ninth.playlist_title = Some("另一合集".into());
        let alternate = queue
            .preview_enqueue(vec![ninth], recipe, None, None)
            .unwrap();
        assert_eq!(
            serde_json::to_value(alternate).unwrap()["rows"][0]["duplicate"],
            false
        );
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn custom_media_tags_survive_clipping_and_keep_the_source_name() {
    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let settings = Settings {
            destination: directory
                .path()
                .join("outputs")
                .to_string_lossy()
                .into_owned(),
            concurrency: 1,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let mut recipe = options(Mode::Video);
        recipe.start = Some(1.0);
        recipe.end = Some(4.0);
        recipe.edit_compatible_mp4 = true;
        recipe.advanced.embed_metadata = true;
        recipe.advanced.write_info_json = true;
        let tags = crate::media_tags::MediaTags {
            title: Some(r"新标题: 100% %(title)s \播客\".into()),
            album: Some("第一季".into()),
            ..Default::default()
        };
        recipe.advanced.media_tags = Some(tags.clone());
        let simulation = tools
            .simulate_download_plan(
                vec![item.clone()],
                recipe.clone(),
                settings.connection.clone(),
                None,
            )
            .await
            .unwrap();
        let preview = serde_json::to_value(simulation).unwrap();
        let planned = preview["rows"][0]["files"][0]["name"].as_str().unwrap();
        assert!(planned.starts_with(&item.title), "{planned}");
        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
        let finished = wait_for_finished(&queue).await.remove(0);
        assert_eq!(finished.status, Status::Done, "{:?}", finished.error);
        assert_eq!(finished.item.title, item.title);
        let output = queue.output_path(&finished.id).unwrap();
        assert_eq!(output.file_name().unwrap().to_str(), Some(planned));
        let review = crate::history_merge::inspect_output(&output, tools.ffprobe_path().unwrap())
            .await
            .unwrap();
        let review = serde_json::to_value(review).unwrap();
        assert!((review["duration"].as_f64().unwrap() - 3.0).abs() < 0.2);
        assert_eq!(review["tags"]["title"], tags.title.unwrap());
        assert_eq!(review["tags"]["album"], tags.album.unwrap());
        let source = fs::read_dir(output.parent().unwrap())
            .unwrap()
            .flatten()
            .find(|file| file.file_name().to_string_lossy().ends_with(".info.json"))
            .unwrap();
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(source.path()).unwrap()).unwrap();
        assert_eq!(metadata["title"], item.title);
        assert!(metadata.get("meta_title").is_none());
        let recovered = crate::batch_import::source_info::recover(&[source.path()]).unwrap();
        let recovered = serde_json::to_value(recovered).unwrap();
        assert_eq!(recovered["links"][0]["url"], item.url);
        assert_eq!(recovered["links"][0]["title"], item.title);
        assert_eq!(recovered["warnings"].as_array().unwrap().len(), 0);
        let restored = tools
            .analyze(
                vec![recovered["links"][0]["url"].as_str().unwrap().into()],
                &queue.settings().connection,
            )
            .await
            .unwrap();
        assert_eq!(restored.items[0].identity(), item.identity());
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn download_selection_matches_preview_and_allows_a_corrected_retry() {
    use crate::connection::Connection;
    use crate::selection::{LiveFilter, MissingMetadata, Rejection, SelectionRules};

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let output = directory.path().join("downloads");
        let settings = Settings {
            destination: output.to_string_lossy().into_owned(),
            concurrency: 3,
            connection: Connection {
                direct: true,
                ..Connection::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let media = tools
            .analyze(vec![format!("{base}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let measured = tools
            .analyze(
                vec![format!("{base}/page-selection.html")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let live = tools
            .analyze(vec![format!("{base}/live.m3u8")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(live.live_status.as_deref(), Some("is_live"));
        for (filter, expected) in [(LiveFilter::OnDemand, true), (LiveFilter::Live, false)] {
            let mut recipe = options(Mode::Video);
            recipe.selection.live_filter = Some(filter);
            let simulation = tools
                .simulate_download_plan(
                    vec![live.clone()],
                    recipe,
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let preview = serde_json::to_value(simulation).unwrap();
            let row = &preview["rows"][0];
            assert_eq!(
                row["filtered"].as_bool().unwrap_or(false),
                expected,
                "{row}"
            );
            let warning = row["warning"].as_str().unwrap();
            assert!(
                warning.contains(if expected {
                    "不符合下载筛选"
                } else {
                    "直播的文件名与大小"
                }),
                "{row}"
            );
        }
        let mut episode = media.clone();
        episode.url = format!("{base}/subscription.xml");
        episode.playlist_index = Some(125);
        episode.source_index = Some(125);
        let cases = [
            (
                media.clone(),
                SelectionRules {
                    filters: vec!["title = 'unrelated fixture'".into()],
                    ..Default::default()
                },
                Rejection::Rules,
            ),
            (
                episode.clone(),
                SelectionRules {
                    date_from: Some("2024-05-21".into()),
                    ..Default::default()
                },
                Rejection::Date,
            ),
            (
                episode,
                SelectionRules {
                    max_age: Some(17),
                    ..Default::default()
                },
                Rejection::Age,
            ),
            (
                measured.clone(),
                SelectionRules {
                    min_duration_seconds: Some(13),
                    filters: vec![
                        "title = 'unrelated fixture'".into(),
                        "title ^= 'QuickDownload'".into(),
                    ],
                    ..Default::default()
                },
                Rejection::MetadataAndRules,
            ),
            (
                measured.clone(),
                SelectionRules {
                    metadata: crate::media_metadata::MediaMetadataRules {
                        max_views: Some(1199),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Rejection::Metadata,
            ),
            (
                media.clone(),
                SelectionRules {
                    metadata: crate::media_metadata::MediaMetadataRules {
                        min_views: Some(0),
                        ..Default::default()
                    },
                    missing_metadata: MissingMetadata::Skip,
                    ..Default::default()
                },
                Rejection::Metadata,
            ),
            (
                measured.clone(),
                SelectionRules {
                    title_excludes: Some("[q&a] '访谈' +".into()),
                    ..Default::default()
                },
                Rejection::Content,
            ),
            (
                measured.clone(),
                SelectionRules {
                    title_contains: Some("[Q&A]".into()),
                    publisher_contains: Some("另一位发布者".into()),
                    ..Default::default()
                },
                Rejection::Content,
            ),
            (
                measured.clone(),
                SelectionRules {
                    live_filter: Some(LiveFilter::Replay),
                    ..Default::default()
                },
                Rejection::Content,
            ),
            (
                media.clone(),
                SelectionRules {
                    publisher_contains: Some("缺少名称时跳过".into()),
                    ..Default::default()
                },
                Rejection::Content,
            ),
            (
                measured.clone(),
                SelectionRules {
                    title_contains: Some("[Q&A]".into()),
                    metadata: crate::media_metadata::MediaMetadataRules {
                        min_views: Some(1201),
                        ..Default::default()
                    },
                    filters: vec!["title ^= 'QuickDownload'".into(), "duration = 1".into()],
                    ..Default::default()
                },
                Rejection::ContentAndRules,
            ),
            (
                measured.clone(),
                SelectionRules {
                    metadata: crate::media_metadata::MediaMetadataRules {
                        min_likes: Some(26),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Rejection::SourceMetadata,
            ),
            (
                measured.clone(),
                SelectionRules {
                    metadata: crate::media_metadata::MediaMetadataRules {
                        license_contains: Some("CC BY".into()),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Rejection::SourceMetadata,
            ),
            (
                measured.clone(),
                SelectionRules {
                    description_excludes: Some("[a&b] '课程' +".into()),
                    ..Default::default()
                },
                Rejection::Content,
            ),
            (
                media.clone(),
                SelectionRules {
                    description_contains: Some("完整说明".into()),
                    ..Default::default()
                },
                Rejection::Content,
            ),
        ];
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        queue.set_archive_skipping(true).unwrap();
        for (media, selection, reason) in &cases {
            let recipe = DownloadOptions {
                selection: selection.clone(),
                ..options(Mode::Video)
            };
            let simulation = tools
                .simulate_download_plan(
                    vec![media.clone()],
                    recipe.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let preview = serde_json::to_value(simulation).unwrap();
            assert_eq!(preview["rows"][0]["warning"], reason.message(), "{preview}");
            assert_eq!(preview["rows"][0]["filtered"], true, "{preview}");
            assert_eq!(preview["rows"][0]["files"], serde_json::json!([]));
            assert_eq!(queue.enqueue(vec![media.clone()], recipe).unwrap().added, 1);
        }
        assert!(!output.exists());
        queue.set_paused(false).unwrap();
        let skipped = wait_for_finished(&queue).await;
        assert_eq!(skipped.len(), cases.len());
        for (task, (_, _, reason)) in skipped.iter().zip(cases.iter()) {
            assert_eq!(task.status, Status::Filtered, "{:?}", task.error);
            assert_eq!(task.error.as_deref(), Some(reason.message()));
            assert!(task.output_path.is_none());
            assert!(!crate::engine::published_dir(task).exists());
        }
        assert!(queue.archive_entries().unwrap().is_empty());
        drop(queue);

        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let first = &queue.snapshot().tasks[0];
        assert_eq!(first.status, Status::Filtered);
        let corrected = DownloadOptions {
            selection: SelectionRules {
                description_excludes: Some("预告".into()),
                metadata: crate::media_metadata::MediaMetadataRules {
                    min_views: Some(1300),
                    ..Default::default()
                },
                filters: vec![
                    "title = 'unrelated fixture'".into(),
                    "title ^= 'QuickDownload'".into(),
                ],
                ..Default::default()
            },
            ..options(Mode::Video)
        };
        let changed = queue
            .retry_with_options(&first.id, media, corrected, None, false, None)
            .unwrap();
        assert_ne!(changed, first.id);
        let completed = wait_for_finished(&queue).await;
        assert_eq!(
            completed[0].status,
            Status::Done,
            "{:?}",
            completed[0].error
        );
        assert!(queue.output_path(&changed).unwrap().is_file());
        assert_eq!(queue.archive_entries().unwrap().len(), 1);

        let known = DownloadOptions {
            selection: SelectionRules {
                min_duration_seconds: Some(12),
                max_duration_seconds: Some(12),
                metadata: crate::media_metadata::MediaMetadataRules {
                    min_views: Some(1200),
                    max_views: Some(1200),
                    min_likes: Some(25),
                    max_comments: Some(7),
                    ..Default::default()
                },
                missing_metadata: MissingMetadata::Skip,
                title_contains: Some(" [q&a] '访谈' + ".into()),
                title_excludes: Some("预告".into()),
                publisher_contains: Some(r#"a & b "原声""#.into()),
                description_contains: Some(" [a&b] '课程' + ".into()),
                description_excludes: Some("预告".into()),
                live_filter: Some(LiveFilter::OnDemand),
                filters: vec!["duration = 1".into(), "title ^= 'QuickDownload'".into()],
                ..Default::default()
            },
            ..options(Mode::Video)
        };
        let previously_skipped = &skipped[3];
        assert_eq!(previously_skipped.item.identity(), measured.identity());
        let simulation = tools
            .simulate_download_plan(
                vec![measured.clone()],
                known.clone(),
                settings.connection,
                None,
            )
            .await
            .unwrap();
        let preview = serde_json::to_value(simulation).unwrap();
        assert_eq!(
            preview["rows"][0]["warning"],
            serde_json::Value::Null,
            "{preview}"
        );
        assert_ne!(preview["rows"][0]["files"], serde_json::json!([]));
        let changed = queue
            .retry_with_options(&previously_skipped.id, measured, known, None, false, None)
            .unwrap();
        let completed = wait_for_finished(&queue).await;
        let task = completed.iter().find(|task| task.id == changed).unwrap();
        assert_eq!(task.status, Status::Done, "{:?}", task.error);
        assert!(queue.output_path(&changed).unwrap().is_file());
        assert_eq!(queue.archive_entries().unwrap().len(), 2);
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn source_video_codec_preferences_match_preview_and_real_output() {
    use crate::model::{
        audio_preference::{AudioPreference, Fallback},
        VideoCodec, VideoCodecPreference,
    };

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/video-codecs.mpd")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let recipe = |codec, required| DownloadOptions {
            container: "mkv".into(),
            quality: Some(720),
            video_codec_preference: Some(VideoCodecPreference { codec, required }),
            ..options(Mode::Video)
        };
        let h264 = recipe(VideoCodec::H264, false);
        let vp9 = recipe(VideoCodec::Vp9, true);
        let av1 = recipe(VideoCodec::Av1, true);
        let fallback = recipe(VideoCodec::Av1, false);
        let mut manual = av1.clone();
        manual.advanced.format_selector = Some("codec-h264".into());
        let mut capped = vp9.clone();
        capped.quality = Some(360);
        let english = AudioPreference {
            languages: vec!["en".into()],
            fallback: Fallback::Required,
            channels: None,
        };
        let mut ordered = h264.clone();
        ordered.audio_preference.clone_from(&english);
        let mut incompatible = ordered.clone();
        incompatible.video_codec_preference = Some(VideoCodecPreference {
            codec: VideoCodec::H264,
            required: true,
        });

        for (config, expected, error) in [
            (&h264, Some(("codec-h264", "avc1.64001e", "fr")), None),
            (&vp9, Some(("codec-vp9", "vp09.00.30.08", "en")), None),
            (&fallback, Some(("codec-vp9", "vp09.00.30.08", "en")), None),
            (&manual, Some(("codec-h264", "avc1.64001e", "fr")), None),
            (&ordered, Some(("codec-vp9", "vp09.00.30.08", "en")), None),
            (&av1, None, Some("未找到符合视频编码偏好的可用格式")),
            (&capped, None, Some("未找到符合视频编码偏好的可用格式")),
            (
                &incompatible,
                None,
                Some(crate::model::VIDEO_AND_AUDIO_UNAVAILABLE),
            ),
        ] {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    config.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let plan = serde_json::to_value(plan).unwrap();
            let row = &plan["rows"][0];
            if let Some((id, codec, language)) = expected {
                assert_eq!(row["warning"], serde_json::Value::Null, "{row}");
                assert_eq!(row["formatIds"], serde_json::json!([id]), "{row}");
                assert_eq!(row["tracks"][0]["videoCodec"], codec, "{row}");
                assert_eq!(row["tracks"][0]["language"], language, "{row}");
            } else {
                assert_eq!(row["warning"].as_str(), error, "{row}");
                assert_eq!(row["files"], serde_json::json!([]));
            }
        }

        let queue = Queue::open(
            &directory.path().join("queue.sqlite3"),
            settings,
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], h264.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(queue.enqueue(vec![item.clone()], h264).unwrap().added, 0);
        assert_eq!(queue.enqueue(vec![item.clone()], vp9).unwrap().added, 1);
        assert_eq!(queue.enqueue(vec![item], av1).unwrap().added, 1);
        queue.set_paused(false).unwrap();
        let finished = wait_for_finished(&queue).await;
        assert_eq!(finished.len(), 3);
        for (task, expected) in finished[..2].iter().zip(["h264", "vp9"]) {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let probe = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "stream=codec_name",
                    "-of",
                    "csv=p=0",
                ])
                .arg(queue.output_path(&task.id).unwrap())
                .output()
                .unwrap();
            assert!(probe.status.success(), "{:?}", probe.stderr);
            assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), expected);
        }
        assert_eq!(finished[2].status, Status::Failed);
        assert_eq!(
            finished[2].error.as_deref(),
            Some("未找到符合视频编码偏好的可用格式")
        );
        let failed = &finished[2];
        let diagnostic = serde_json::to_value(queue.task_diagnostics(&failed.id).unwrap()).unwrap();
        assert_eq!(diagnostic["suggestion"], "videoCodecFallback");
        let id = queue
            .retry_with_options(&failed.id, failed.item.clone(), fallback, None, false, None)
            .unwrap();
        let retried = wait_for_finished(&queue).await;
        assert_eq!(retried.len(), 3);
        assert_eq!(retried[2].id, id);
        assert_eq!(retried[2].status, Status::Done, "{:?}", retried[2].error);
        assert_eq!(retried[2].destination, failed.destination);
        assert!(queue.output_path(&id).unwrap().is_file());
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn source_picture_preferences_match_preview_and_real_output() {
    use crate::model::{
        audio_preference::{AudioPreference, Fallback},
        video_picture::{DynamicRange, Preference},
        VideoCodec, VideoCodecPreference,
    };

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let settings = Settings {
            destination: directory.path().join("downloads").to_string_lossy().into(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let item = tools
            .analyze(
                vec![format!("{base}/video-picture.mpd")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        assert!(item
            .formats
            .iter()
            .any(|format| format.dynamic_range.as_deref() == Some("HDR10")
                && format.fps == Some(60.0)));
        let config = |dynamic_range, min_fps, max_fps, required| DownloadOptions {
            container: "mkv".into(),
            video_picture_preference: Preference {
                dynamic_range,
                min_fps,
                max_fps,
                required,
            },
            ..options(Mode::Video)
        };
        let sdr = config(Some(DynamicRange::Sdr), None, Some(24.0), true);
        let mut hdr = config(Some(DynamicRange::Hdr), Some(59.94), Some(60.0), true);
        hdr.video_codec_preference = Some(VideoCodecPreference {
            codec: VideoCodec::H264,
            required: false,
        });
        let mut optional = config(Some(DynamicRange::Hdr), Some(59.94), None, false);
        optional.video_codec_preference = hdr.video_codec_preference;
        let missing = config(Some(DynamicRange::DolbyVision), None, None, true);
        let hlg = config(Some(DynamicRange::Hlg), None, None, false);
        let mut ordered = optional.clone();
        ordered.audio_preference = AudioPreference {
            languages: vec!["fr".into(), "en".into()],
            fallback: Fallback::Required,
            channels: None,
        };
        let mut manual = missing.clone();
        manual.advanced.format_selector = Some("picture-sdr".into());
        let mut conflict = hdr.clone();
        conflict.container = "mov".into();
        assert!(conflict.validate().unwrap_err().contains("仅处理 SDR"));
        assert!(config(None, Some(60.0), Some(24.0), true)
            .validate()
            .is_err());

        let sorted = |expression: &str| DownloadOptions {
            container: "mkv".into(),
            advanced: crate::advanced::AdvancedOptions {
                format_sort: Some(expression.into()),
                ..Default::default()
            },
            ..options(Mode::Video)
        };
        let motion = sorted("fps,res");
        let smaller = sorted("+size,+br,+res,+fps");
        let target = sorted("fps~25,+size");

        for (options, expected_id, warning) in [
            (&sdr, Some("picture-sdr"), None),
            (&hdr, Some("picture-hdr"), None),
            (&optional, Some("picture-hdr"), None),
            (&manual, Some("picture-sdr"), None),
            (&ordered, Some("picture-sdr"), Some("未匹配所设画面规格")),
            (&hlg, Some("picture-hdr"), Some("未匹配所设画面规格")),
            (&missing, None, Some("未找到符合源画面规格")),
            (&motion, Some("picture-hdr"), None),
            (&smaller, Some("picture-sdr"), None),
            (&target, Some("picture-sdr"), None),
        ] {
            let plan = tools
                .simulate_download_plan(
                    vec![item.clone()],
                    options.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let report = serde_json::to_value(plan).unwrap();
            let row = &report["rows"][0];
            match warning {
                Some(warning) => assert!(
                    row["warning"]
                        .as_str()
                        .is_some_and(|reason| reason.contains(warning)),
                    "{row}"
                ),
                None => assert!(row["warning"].is_null(), "{row}"),
            }
            if let Some(id) = expected_id {
                let (range, fps) = if id == "picture-sdr" {
                    ("SDR", 24.0)
                } else {
                    ("HDR10", 60.0)
                };
                assert_eq!(row["formatIds"], serde_json::json!([id]), "{row}");
                assert_eq!(row["tracks"][0]["dynamicRange"], range, "{row}");
                assert_eq!(row["tracks"][0]["fps"].as_f64(), Some(fps), "{row}");
            } else {
                assert_eq!(row["files"], serde_json::json!([]));
            }
        }

        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings, tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        assert_eq!(
            queue
                .enqueue(vec![item.clone()], sdr.clone())
                .unwrap()
                .added,
            1
        );
        assert_eq!(queue.enqueue(vec![item.clone()], sdr).unwrap().added, 0);
        assert_eq!(queue.enqueue(vec![item.clone()], hdr).unwrap().added, 1);
        assert_eq!(queue.enqueue(vec![item.clone()], missing).unwrap().added, 1);
        for recipe in [motion, smaller, target] {
            assert_eq!(queue.enqueue(vec![item.clone()], recipe).unwrap().added, 1);
        }
        queue.set_paused(false).unwrap();
        let finished = wait_for_finished(&queue).await;
        for (task, (range, fps)) in finished[..2]
            .iter()
            .zip([("SDR", 24.0), ("HDR · PQ", 60.0)])
        {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let media = crate::history_merge::inspect_output(
                &queue.output_path(&task.id).unwrap(),
                ffprobe,
            )
            .await
            .unwrap();
            let output = serde_json::to_value(media).unwrap();
            assert_eq!(output["tracks"][0]["dynamicRange"], range, "{output}");
            assert_eq!(
                output["tracks"][0]["averageFps"].as_f64(),
                Some(fps),
                "{output}"
            );
        }
        assert_eq!(finished[2].status, Status::Failed);
        assert!(finished[2]
            .error
            .as_ref()
            .is_some_and(|error| error.contains("未找到符合源画面规格")));
        for (task, fps) in finished[3..].iter().zip([60.0, 24.0, 24.0]) {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let output = queue.output_path(&task.id).unwrap();
            let media = crate::history_merge::inspect_output(&output, ffprobe)
                .await
                .unwrap();
            let report = serde_json::to_value(media).unwrap();
            assert_eq!(
                report["tracks"][0]["averageFps"].as_f64(),
                Some(fps),
                "{report}"
            );
        }
    });
}

#[test]
#[ignore = "requires bundled media tools and a running tests/media_fixture.py server"]
fn simulate_download_plan_matches_real_selected_tracks_and_published_filenames() {
    use crate::advanced::{FilenameStyle, FormatCheck};
    use crate::clips::ClipRange;

    tauri::async_runtime::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let cache = directory.path().join("cache");
        let tools = Tools::discover(&resources, cache.clone());
        let base =
            std::env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
        let output = directory.path().join("outputs");
        fs::create_dir(&output).unwrap();
        let settings = Settings {
            destination: output.to_string_lossy().into_owned(),
            concurrency: 3,
            folder_by: Default::default(),
            transcription: Default::default(),
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
        };
        let urls = ["master.m3u8", "fixture.mp4", "page.html"]
            .iter()
            .map(|name| format!("{base}/{name}"))
            .collect();
        let analysis = tools.analyze(urls, &settings.connection).await.unwrap();
        assert_eq!(analysis.items.len(), 3, "{:?}", analysis.warnings);
        let queue = Queue::open(
            &directory.path().join("plans.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        let archive_before = queue.archive_info().unwrap().count;
        let snapshot_before = serde_json::to_value(queue.snapshot()).unwrap();

        let mut merge = options(Mode::Video);
        merge.container = "mkv".into();
        merge.advanced.format_sort = Some("+height".into());
        merge.advanced.format_sort_force = true;
        merge.advanced.format_check = Some(FormatCheck::All);
        let mut audio = options(Mode::Audio);
        audio.audio_format = "aac".into();
        let mut clips = options(Mode::Video);
        clips.clips = vec![
            ClipRange {
                start: 4.0,
                end: 6.0,
            },
            ClipRange {
                start: 1.0,
                end: 2.0,
            },
        ];
        clips.advanced.filename_style = Some(FilenameStyle::Custom);
        clips.advanced.filename_template = Some("{id} · {title}".into());
        let mut paired_track = options(Mode::Video);
        paired_track.advanced.format_selector = Some("1200+ba".into());
        let mut silent_track = options(Mode::Video);
        silent_track.advanced.format_selector = Some("1200".into());
        let mut remux = options(Mode::Video);
        remux.container = "mkv".into();
        let mut encode = options(Mode::Video);
        encode.container = "webm".into();
        let mut cases = vec![
            (
                analysis.items[0].clone(),
                merge,
                vec!["1200", "audio-Main"],
                "mkv",
                1,
            ),
            (analysis.items[1].clone(), audio, vec!["mp4"], "aac", 1),
            (analysis.items[2].clone(), clips, vec!["0"], "mp4", 2),
            (
                analysis.items[0].clone(),
                paired_track,
                vec!["1200", "audio-Main"],
                "mp4",
                1,
            ),
            (
                analysis.items[0].clone(),
                silent_track,
                vec!["1200"],
                "mp4",
                1,
            ),
            (
                analysis.items[1].clone(),
                options(Mode::Video),
                vec!["mp4"],
                "mp4",
                1,
            ),
            (analysis.items[1].clone(), remux, vec!["mp4"], "mkv", 1),
            (analysis.items[1].clone(), encode, vec!["mp4"], "webm", 1),
        ];
        let mut plans = Vec::new();
        for (index, (item, recipe, formats, extension, count)) in cases.iter().enumerate() {
            let preview = serde_json::to_value(
                tools
                    .simulate_download_plan(
                        vec![item.clone()],
                        recipe.clone(),
                        settings.connection.clone(),
                        None,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(preview["skippedCount"], 0);
            let plan = &preview["rows"][0];
            assert_eq!(plan["key"], item.identity());
            assert_eq!(plan["formatIds"], serde_json::to_value(formats).unwrap());
            assert!(plan["sourceId"].is_string());
            assert!(plan["sourceBytes"].is_null());
            assert_eq!(plan["approximate"], false);
            let expected_step = match index {
                0 | 3 => Some("mergeTracks"),
                2 => Some("preciseClip"),
                5 => Some("save"),
                6 => Some("remux"),
                7 => Some("videoEncode"),
                _ => None,
            };
            if let Some(step) = expected_step {
                assert!(
                    plan["processing"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!(step)),
                    "{plan}"
                );
            }
            let names = plan["files"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| {
                    assert!(file["bytes"].is_null());
                    let filename = file["name"].as_str().unwrap();
                    assert!(filename.ends_with(&format!(".{extension}")), "{plan}");
                    filename.to_owned()
                })
                .collect::<Vec<_>>();
            assert_eq!(names.len(), *count, "{plan}");
            plans.push(names);
        }
        assert_eq!(
            plans[2],
            [
                "page-1 · QuickDownload local fixture (1)-片段001.mp4",
                "page-1 · QuickDownload local fixture (1)-片段002.mp4"
            ]
        );
        let sized = tools
            .analyze(
                vec![format!("{base}/plan-choices.smil")],
                &settings.connection,
            )
            .await
            .unwrap()
            .items
            .remove(0);
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for (height, prefer_small, expected_id, input) in [
            (360, false, "http-400", "fixture.mp4"),
            (720, false, "http-800", "plan-720.mp4"),
            (720, true, "http-400", "fixture.mp4"),
        ] {
            let mut recipe = options(Mode::Video);
            recipe.quality = Some(height);
            if prefer_small {
                recipe.advanced.format_sort = Some("+height".into());
                recipe.advanced.format_sort_force = true;
            }
            let length = http
                .head(format!("{base}/{input}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .headers()[reqwest::header::CONTENT_LENGTH]
                .to_str()
                .unwrap()
                .parse::<u64>()
                .unwrap();
            let preview = serde_json::to_value(
                tools
                    .simulate_download_plan(
                        vec![sized.clone()],
                        recipe,
                        settings.connection.clone(),
                        None,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            let plan = &preview["rows"][0];
            assert_eq!(
                plan["formatIds"],
                serde_json::json!([expected_id]),
                "{plan}"
            );
            assert_eq!(plan["sourceBytes"], length, "{plan}");
            assert_eq!(plan["approximate"], false);
        }
        assert_eq!(queue.archive_info().unwrap().count, archive_before);
        assert_eq!(
            serde_json::to_value(queue.snapshot()).unwrap(),
            snapshot_before
        );
        assert!(fs::read_dir(&output).unwrap().next().is_none());

        let mut invalid = analysis.items[0].clone();
        invalid.url = format!("{base}/private-irrelevant-secret.html");
        let failed = serde_json::to_value(
            tools
                .simulate_download_plan(
                    vec![invalid],
                    options(Mode::Video),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        let warning = failed["rows"][0]["warning"].as_str().unwrap();
        assert!(warning.contains("404"), "{warning}");
        assert!(!warning.contains("private-irrelevant-secret"), "{warning}");

        let subs = serde_json::to_value(
            tools
                .simulate_download_plan(
                    vec![analysis.items[2].clone()],
                    options(Mode::Subs),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(subs["rows"][0]["files"], serde_json::json!([]));
        assert_eq!(
            subs["rows"][0]["processing"],
            serde_json::json!(["sidecars"])
        );
        assert!(subs["rows"][0]["sidecars"]
            .as_array()
            .is_some_and(|files| { files.iter().any(|file| file["kind"] == "subtitle") }));

        let mut batch = vec![analysis.items[0].clone(); 2];
        for index in 1..=124 {
            let mut live = analysis.items[0].clone();
            live.url = format!("{base}/currently-live-{index}");
            live.live_status = Some("is_live".into());
            batch.push(live);
        }
        let preview = serde_json::to_value(
            tools
                .simulate_download_plan(
                    batch,
                    options(Mode::Video),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["rows"].as_array().unwrap().len(), 12);
        assert_eq!(preview["skippedCount"], 113);
        assert!(preview["rows"][1]["warning"]
            .as_str()
            .unwrap()
            .contains("直播"));

        for (item, recipe, ..) in cases.drain(..) {
            assert_eq!(queue.enqueue(vec![item], recipe).unwrap().added, 1);
        }
        let tasks = wait_for_finished(&queue).await;
        assert_eq!(tasks.len(), 8);
        let ffprobe = resources
            .join("tools")
            .join(format!("ffprobe{}", std::env::consts::EXE_SUFFIX));
        let direct_bytes = http
            .get(format!("{base}/fixture.mp4"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        for (index, (task, expected)) in tasks.iter().zip(&plans).enumerate() {
            assert_eq!(task.status, Status::Done, "{:?}", task.error);
            let directory = crate::engine::published_dir(task);
            for name in expected {
                let file = directory.join(name);
                assert!(file.is_file(), "missing {file:?}");
                let result = Command::new(&ffprobe)
                    .args([
                        "-v",
                        "error",
                        "-show_entries",
                        "format=format_name:stream=codec_name,codec_type",
                        "-of",
                        "json",
                    ])
                    .arg(&file)
                    .output()
                    .unwrap();
                assert!(result.status.success());
                let media: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
                let format = media["format"]["format_name"].as_str().unwrap();
                match index {
                    0 => {
                        assert!(format.contains("matroska"));
                        assert_eq!(media["streams"].as_array().unwrap().len(), 2);
                    }
                    1 => {
                        assert_eq!(format, "aac");
                        assert_eq!(media["streams"][0]["codec_name"], "aac");
                    }
                    3 | 4 => {
                        assert!(format.contains("mp4"));
                        let streams = media["streams"].as_array().unwrap();
                        assert!(streams.iter().any(|stream| stream["codec_type"] == "video"));
                        assert_eq!(
                            streams.iter().any(|stream| stream["codec_type"] == "audio"),
                            index == 3
                        );
                    }
                    5 => assert_eq!(fs::read(file).unwrap().as_slice(), direct_bytes.as_ref()),
                    6 => {
                        assert!(format.contains("matroska"));
                        assert_eq!(media["streams"][0]["codec_name"], "h264");
                        assert_eq!(media["streams"][1]["codec_name"], "aac");
                    }
                    7 => {
                        assert!(format.contains("webm"));
                        assert_eq!(media["streams"][0]["codec_name"], "vp9");
                        assert_eq!(media["streams"][1]["codec_name"], "opus");
                    }
                    _ => assert!(format.contains("mp4")),
                }
            }
        }
    });
}
