use super::Queue;
use crate::{
    connection::Connection,
    engine::Tools,
    history_merge::MergeMode,
    model::{BatchMergeRequest, MediaItem, Mode, Settings, Status, Task},
    smoke::options,
};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[test]
#[ignore = "requires bundled tools and tests/transfer_fixture.py"]
fn batch_merge_reuses_finished_video_and_preserves_order_across_reopen() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new();
        let items = fixture
            .analyze(&["batch-red.mp4", "batch-blue.mp4"], 2)
            .await;
        let (red, blue) = (&items[0], &items[1]);
        let recipe = options(Mode::Video);
        let queue = fixture.open();
        assert_eq!(
            queue
                .enqueue(vec![red.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        let tasks = until_settled(&queue, None).await;
        let red_task = input(&tasks, red);
        assert_eq!(red_task.status, Status::Done, "{:?}", red_task.error);
        let red_path = queue.output_path(&red_task.id).unwrap();
        let original = fs::read(&red_path).unwrap();
        queue.set_paused(true).unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].skipped_fragments = true;
            runtime.commit(next).unwrap();
        }

        let request = || BatchMergeRequest {
            mode: MergeMode::Compatible,
            title: Some("实测蓝红拼接".into()),
        };
        let preview = queue
            .preview_items(
                vec![blue.clone(), red.clone()],
                recipe.clone(),
                None,
                None,
                super::BatchOptions {
                    merge: Some(request()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(
            preview
                .rows
                .iter()
                .map(|row| row.key.clone())
                .collect::<Vec<_>>(),
            [blue.identity(), red.identity()]
        );
        assert!(preview.rows[1].duplicate);
        assert!(preview.rows[1].existing_task_skipped_fragments);
        assert!(!preview.rows[0].existing_task_skipped_fragments);

        let enqueue = || {
            queue
                .enqueue_merge(
                    vec![blue.clone(), red.clone()],
                    recipe.clone(),
                    None,
                    None,
                    request(),
                )
                .unwrap()
        };
        let report = enqueue();
        assert_eq!((report.added, report.reused), (1, 1));
        let merge_id = report.merge_id.unwrap();
        let duplicate = enqueue();
        assert_eq!((duplicate.added, duplicate.reused), (0, 2));
        assert_eq!(duplicate.merge_id.as_deref(), Some(merge_id.as_str()));
        let queued = queue.snapshot();
        let blue_id = input(&queued.tasks, blue).id.clone();
        let dependencies = [blue_id.as_str(), red_task.id.as_str()];
        assert_eq!(queued.tasks.len(), 3);
        assert_eq!(input(&queued.tasks, blue).status, Status::Waiting);
        assert_eq!(task(&queued.tasks, &merge_id).status, Status::Waiting);
        assert_dependencies(task(&queued.tasks, &merge_id), &dependencies);
        assert!(!queue.has_workers());
        drop(queue);

        let reopened = fixture.open();
        let paused = reopened.snapshot();
        assert!(paused.paused);
        assert_eq!(task(&paused.tasks, &merge_id).status, Status::Waiting);
        assert_dependencies(task(&paused.tasks, &merge_id), &dependencies);
        reopened.kick();
        assert!(!reopened.has_workers());
        reopened.set_paused(false).unwrap();
        let tasks = until_settled(&reopened, None).await;
        assert_eq!(tasks.len(), 3);
        for current in &tasks {
            assert_eq!(
                current.status,
                Status::Done,
                "{}: {:?}",
                current.item.title,
                current.error
            );
        }
        assert_dependencies(task(&tasks, &merge_id), &dependencies);
        assert!(task(&tasks, &merge_id).skipped_fragments);
        assert!(!task(&tasks, &blue_id).skipped_fragments);
        assert_eq!(reopened.output_path(&red_task.id).unwrap(), red_path);
        assert!(
            fs::read(red_path).unwrap() == original,
            "reused original bytes changed"
        );
        let blue_path = reopened.output_path(&blue_id).unwrap();
        let merged = reopened.output_path(&merge_id).unwrap();
        assert_ne!(blue_path, merged);
        assert_eq!(
            merged.file_name().and_then(|name| name.to_str()),
            Some("实测蓝红拼接.mp4")
        );
        assert_media(&fixture, &blue_path, 320, 180, 1.8);
        assert_media(&fixture, &merged, 320, 180, 3.0);
        assert_color(&fixture, &merged, "0.4", 2);
        assert_color(&fixture, &merged, "2.4", 0);
        drop(reopened);
        let reopened = fixture.open();
        let delivery = crate::history_delivery::preview(&reopened, vec![merge_id], None).unwrap();
        assert_eq!(
            serde_json::to_value(delivery).unwrap()["groups"][0]["skippedFragments"],
            true
        );
    });
}

#[test]
#[ignore = "requires bundled tools and tests/transfer_fixture.py"]
fn replacing_a_failed_link_rebinds_the_batch_to_the_new_media() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new();
        let expired = format!("transfer-disabled.html?run={}", uuid::Uuid::new_v4());
        let mut items = fixture.analyze(&["batch-red.mp4", &expired], 2).await;
        items[1].source_index = Some(6);
        items[1].playlist_title = Some("原合集".into());
        let original_source = items[1].clone();
        let mut recipe = options(Mode::Video);
        recipe.transfer.retries = Some(0);
        let queue = fixture.open();
        let report = queue
            .enqueue_merge(
                items.clone(),
                recipe.clone(),
                None,
                None,
                BatchMergeRequest {
                    mode: MergeMode::Compatible,
                    title: None,
                },
            )
            .unwrap();
        let merge_id = report.merge_id.unwrap();
        let tasks = until_settled(&queue, Some(&merge_id)).await;
        let first = input(&tasks, &items[0]);
        let failed = input(&tasks, &original_source);
        assert_eq!(first.status, Status::Done);
        assert_eq!(failed.status, Status::Failed);
        queue.set_paused(true).unwrap();

        let new_item = fixture.analyze(&["batch-blue.mp4"], 1).await.remove(0);
        assert!(queue
            .retry_with_options(
                &failed.id,
                new_item.clone(),
                recipe.clone(),
                None,
                false,
                None
            )
            .unwrap_err()
            .contains("原任务"));
        assert!(queue
            .replace_failed_source(
                &failed.id,
                items[0].clone(),
                recipe.clone(),
                None,
                false,
                None
            )
            .unwrap_err()
            .contains("已有相同下载"));
        assert_dependencies(
            task(&queue.snapshot().tasks, &merge_id),
            &[&first.id, &failed.id],
        );
        let new_id = queue
            .replace_failed_source(&failed.id, new_item.clone(), recipe, None, false, None)
            .unwrap();
        drop(queue);

        let queue = fixture.open();
        let waiting = queue.snapshot().tasks;
        assert_eq!(waiting.len(), tasks.len());
        assert_eq!(
            waiting.iter().position(|task| task.id == new_id),
            tasks.iter().position(|task| task.id == failed.id)
        );
        let changed = task(&waiting, &new_id);
        assert_eq!(changed.item.url, new_item.url);
        assert_eq!(changed.item.title, new_item.title);
        assert_eq!(changed.item.source_index, Some(6));
        assert_eq!(changed.item.playlist_title.as_deref(), Some("原合集"));
        assert_eq!(changed.item.archive_keys, new_item.archive_keys);
        assert_eq!(changed.destination, failed.destination);
        assert_eq!(changed.batch_id, failed.batch_id);
        assert_dependencies(task(&waiting, &merge_id), &[&first.id, &new_id]);

        queue.set_paused(false).unwrap();
        let finished = until_settled(&queue, None).await;
        assert_eq!(task(&finished, &new_id).status, Status::Done);
        let merged = queue.output_path(&merge_id).unwrap();
        assert_color(&fixture, &merged, "0.4", 0);
        assert_color(&fixture, &merged, "2.4", 2);
    });
}

#[test]
#[ignore = "requires bundled tools and tests/transfer_fixture.py"]
fn batch_merge_waits_for_failed_input_and_rebinds_edited_retry() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new();
        let transient = format!("transfer-disabled.html?run={}", uuid::Uuid::new_v4());
        let items = fixture.analyze(&["batch-red.mp4", &transient], 2).await;
        let mut recipe = options(Mode::Video);
        recipe.transfer.retries = Some(0);
        let queue = fixture.open();
        let report = queue
            .enqueue_merge(
                items.clone(),
                recipe.clone(),
                None,
                None,
                BatchMergeRequest {
                    mode: MergeMode::Compatible,
                    title: None,
                },
            )
            .unwrap();
        assert_eq!((report.added, report.reused), (2, 0));
        let merge_id = report.merge_id.unwrap();
        let tasks = until_settled(&queue, Some(&merge_id)).await;
        let first = input(&tasks, &items[0]);
        let failed = input(&tasks, &items[1]);
        assert_eq!(first.status, Status::Done, "{:?}", first.error);
        assert_eq!(failed.status, Status::Failed, "{:?}", failed.error);
        assert_eq!(task(&tasks, &merge_id).status, Status::Waiting);
        assert_dependencies(task(&tasks, &merge_id), &[&first.id, &failed.id]);
        assert!(queue.output_path(&merge_id).is_err());

        queue.set_paused(true).unwrap();
        recipe.transfer.retries = Some(1);
        let replacement = queue
            .retry_with_options(&failed.id, items[1].clone(), recipe, None, false, None)
            .unwrap();
        assert_ne!(failed.id, replacement);
        let tasks = queue.snapshot().tasks;
        assert!(tasks.iter().all(|current| current.id != failed.id));
        assert_eq!(task(&tasks, &replacement).status, Status::Waiting);
        assert_dependencies(task(&tasks, &merge_id), &[&first.id, &replacement]);
        drop(queue);

        let reopened = fixture.open();
        let paused = reopened.snapshot();
        assert!(paused.paused);
        assert_dependencies(task(&paused.tasks, &merge_id), &[&first.id, &replacement]);
        reopened.set_paused(false).unwrap();
        let finished = until_settled(&reopened, None).await;
        assert_eq!(finished.len(), 3);
        for current in &finished {
            assert_eq!(
                current.status,
                Status::Done,
                "{}: {:?}",
                current.item.title,
                current.error
            );
        }
        assert!(reopened.output_path(&first.id).unwrap().is_file());
        assert!(reopened.output_path(&replacement).unwrap().is_file());
        let merged = reopened.output_path(&merge_id).unwrap();
        assert_media(&fixture, &merged, 160, 90, 13.2);
        assert_color(&fixture, &merged, "0.4", 0);
    });
}

#[test]
#[ignore = "requires bundled tools and tests/transfer_fixture.py"]
fn batch_merge_recovers_reused_input_skipped_by_active_archive() {
    tauri::async_runtime::block_on(async {
        let fixture = Fixture::new();
        let items = fixture.analyze(&["batch-merge.xml"], 2).await;
        let (blue, red) = (&items[0], &items[1]);
        assert!(blue.url.ends_with("/batch-blue.mp4"));
        assert_eq!(blue.source_index, Some(1));
        assert!(red.url.ends_with("/batch-red.mp4"));
        assert_eq!(red.source_index, Some(2));

        let queue = fixture.open();
        let archive = fixture.directory.path().join("archive.txt");
        fs::write(&archive, "generic batch-blue\n").unwrap();
        assert_eq!(queue.import_archive(&archive).unwrap().added, 1);
        assert!(queue.set_archive_skipping(true).unwrap().skipping);
        let recipe = options(Mode::Video);
        assert_eq!(
            queue
                .enqueue(vec![blue.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        let archived = until_settled(&queue, None).await;
        let ordinary = input(&archived, blue);
        assert_eq!(ordinary.status, Status::Archived, "{:?}", ordinary.error);
        assert!(queue.output_path(&ordinary.id).is_err());

        queue.set_paused(true).unwrap();
        queue.action(&ordinary.id, "remove").unwrap();
        assert_eq!(
            queue
                .enqueue(vec![blue.clone()], recipe.clone())
                .unwrap()
                .added,
            1
        );
        let report = queue
            .enqueue_merge(
                items.clone(),
                recipe,
                None,
                None,
                BatchMergeRequest {
                    mode: MergeMode::Compatible,
                    title: None,
                },
            )
            .unwrap();
        assert_eq!((report.added, report.reused), (1, 1));
        let merge_id = report.merge_id.unwrap();
        let pending = queue.snapshot();
        let reused = input(&pending.tasks, blue);
        assert_eq!(reused.status, Status::Waiting);
        assert!(!reused.ignore_archive);
        assert_dependencies(
            task(&pending.tasks, &merge_id),
            &[&reused.id, &input(&pending.tasks, red).id],
        );

        queue.set_paused(false).unwrap();
        let finished = until_settled(&queue, None).await;
        assert_eq!(finished.len(), 3);
        for current in &finished {
            assert_eq!(
                current.status,
                Status::Done,
                "{}: {:?}",
                current.item.title,
                current.error
            );
        }
        let downloaded = input(&finished, blue);
        assert_eq!(downloaded.id, reused.id);
        assert!(downloaded.ignore_archive);
        assert!(queue.output_path(&reused.id).unwrap().is_file());
        assert!(queue.archive_info().unwrap().skipping);
        let merged = queue.output_path(&merge_id).unwrap();
        assert_media(&fixture, &merged, 320, 180, 3.0);
    });
}

struct Fixture {
    directory: tempfile::TempDir,
    settings: Settings,
    tools: Tools,
    base: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let resources =
            PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").expect("media tools directory"));
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:44582".into());
        let tools = Tools::discover(&resources, directory.path().join("cache"));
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
        Self {
            directory,
            settings,
            tools,
            base,
        }
    }

    fn open(&self) -> Queue {
        Queue::open(
            &self.directory.path().join("queue.sqlite3"),
            self.settings.clone(),
            self.tools.clone(),
        )
        .unwrap()
    }

    async fn analyze(&self, paths: &[&str], expected: usize) -> Vec<MediaItem> {
        let items = self
            .tools
            .analyze(
                paths
                    .iter()
                    .map(|path| format!("{}/{path}", self.base))
                    .collect(),
                &self.settings.connection,
            )
            .await
            .unwrap();
        assert_eq!(items.items.len(), expected, "{:?}", items.warnings);
        items.items
    }
}

async fn until_settled(queue: &Queue, blocked_merge: Option<&str>) -> Vec<Task> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let tasks = queue.snapshot().tasks;
            if !queue.has_workers()
                && !tasks.is_empty()
                && tasks.iter().all(|task| {
                    matches!(
                        task.status,
                        Status::Done
                            | Status::Failed
                            | Status::Archived
                            | Status::Limited
                            | Status::Filtered
                    ) || (task.status == Status::Waiting && blocked_merge == Some(task.id.as_str()))
                })
            {
                return tasks;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "queue timed out: {:?}",
            queue
                .snapshot()
                .tasks
                .iter()
                .map(|task| (&task.item.title, task.status, &task.error))
                .collect::<Vec<_>>()
        )
    })
}

fn input<'a>(tasks: &'a [Task], item: &MediaItem) -> &'a Task {
    tasks
        .iter()
        .find(|task| task.batch_merge.is_none() && task.item.identity() == item.identity())
        .unwrap()
}

fn task<'a>(tasks: &'a [Task], id: &str) -> &'a Task {
    tasks.iter().find(|task| task.id == id).unwrap()
}

fn assert_dependencies(task: &Task, ids: &[&str]) {
    assert_eq!(task.batch_merge.as_ref().unwrap().inputs.as_slice(), ids);
}

fn assert_media(fixture: &Fixture, path: &Path, width: u64, height: u64, seconds: f64) {
    let (_, ffprobe) = fixture.tools.ffmpeg_tools().unwrap();
    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:stream=codec_name,codec_type,width,height",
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
    let info: Value = serde_json::from_slice(&probe.stdout).unwrap();
    let duration = info["format"]["duration"]
        .as_str()
        .unwrap()
        .parse::<f64>()
        .unwrap();
    assert!(
        (duration - seconds).abs() < 0.14,
        "{path:?}: got {duration}, expected {seconds}"
    );
    let tracks = info["streams"].as_array().unwrap();
    assert!(tracks
        .iter()
        .any(|track| track["codec_name"] == "aac" && track["codec_type"] == "audio"));
    let video = tracks
        .iter()
        .find(|track| track["codec_type"] == "video")
        .unwrap();
    assert_eq!(video["codec_name"], "h264");
    assert_eq!(video["width"], width);
    assert_eq!(video["height"], height);
}

fn assert_color(fixture: &Fixture, path: &Path, time: &str, channel: usize) {
    let (ffmpeg, _) = fixture.tools.ffmpeg_tools().unwrap();
    let frame = Command::new(ffmpeg)
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(path)
        .args([
            "-ss",
            time,
            "-map",
            "0:v:0",
            "-vf",
            "scale=1:1",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        frame.status.success(),
        "{}",
        String::from_utf8_lossy(&frame.stderr)
    );
    assert_eq!(frame.stdout.len(), 3);
    for (index, level) in frame.stdout.iter().copied().enumerate() {
        assert!(
            if index == channel {
                level > 200
            } else {
                level < 45
            },
            "unexpected pixel at {time}s: {:?}",
            frame.stdout
        );
    }
}
