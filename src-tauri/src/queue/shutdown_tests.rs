use super::*;
use crate::{engine::DownloadArtifacts, smoke::options};

#[test]
fn shutdown_saves_workers_progress_and_accepts_already_completed_output() {
    let root = tempfile::tempdir().unwrap();
    let queue = tests::paused_queue(root.path());
    queue
        .enqueue_items(
            vec![tests::media(1), tests::media(2)],
            options(Mode::Video),
            None,
            None,
            false,
            BatchOptions {
                failure_limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    let tasks = {
        let mut runtime = queue.state.lock().unwrap();
        let mut snapshot = runtime.snapshot.clone();
        for task in &mut snapshot.tasks {
            task.status = Status::Downloading;
            runtime.workers.insert(
                task.id.clone(),
                Worker {
                    cancel: watch::channel(false).0,
                    finish_recording: watch::channel(false).0,
                    trace: TraceBuilder::default(),
                    site: None,
                    recovery_deadline: None,
                    network_failure: None,
                    next_live_check_at: None,
                },
            );
        }
        runtime.commit(snapshot).unwrap();
        runtime.snapshot.tasks.clone()
    };
    let [partial, finished] = tasks.as_slice() else {
        panic!("expected two downloads");
    };
    let step = DownloadStep {
        kind: DownloadStepKind::Audio,
        track: None,
    };
    queue.progress(
        &partial.id,
        Update::Transfer {
            progress: Some(42.0),
            speed: Some(25000.0),
            eta: Some(12.0),
            step: Some(step),
        },
    );
    let staging = staging_dir(finished);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("result.mp4"), b"completed output").unwrap();
    assert_eq!(queue.begin_shutdown(), Some(Duration::from_secs(4)));
    queue.finish(partial, Err("任务已暂停".into()), false);
    queue.finish(
        finished,
        Ok(DownloadOutcome::Published(DownloadArtifacts {
            entries: Vec::new(),
            media_files: vec!["result.mp4".into()],
            subtitle_files: Vec::new(),
            audio_files: Vec::new(),
            publication_time: None,
            media_issues: Vec::new(),
            missing_attachments: Vec::new(),
            missing_subtitle_tracks: Vec::new(),
            video_audio: BTreeMap::new(),
        })),
        false,
    );
    assert!(!queue.has_workers());
    assert_eq!(queue.snapshot().tasks[1].status, Status::Done);
    drop(queue);

    let queue = tests::paused_queue(root.path());
    let recovered = queue.snapshot();
    let task = &recovered.tasks[0];
    assert_eq!(task.id, partial.id);
    assert_eq!(task.status, Status::Waiting);
    assert_eq!(task.progress, Some(42.0));
    assert_eq!(task.download_step, Some(step));
    assert_eq!((task.speed, task.eta), (None, None));
    assert_eq!(
        recovered.download_batches[task.batch_id.as_ref().unwrap()].failures,
        0
    );
    assert_eq!(recovered.tasks[1].media_files, ["result.mp4"]);
    assert_eq!(
        fs::read(queue.output_path(&finished.id).unwrap()).unwrap(),
        b"completed output"
    );
}

#[test]
#[ignore = "requires bundled tools and the local transfer fixture"]
fn shutdown_resumes_at_the_actual_partial_offset() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let fixture = PathBuf::from(std::env::var_os("QD_TEST_FIXTURE_MEDIA").unwrap());
        let run = Uuid::new_v4();
        let settings = Settings {
            destination: root.path().join("Downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            folder_by: FolderBy::Flat,
            transcription: Default::default(),
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
        };
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let database = root.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let item = MediaItem {
            url: format!("{base}/transfer-throttled.html?run={run}"),
            ..tests::media(1)
        };
        queue.enqueue(vec![item], options(Mode::Video)).unwrap();
        let (before, part) = tokio::time::timeout(Duration::from_secs(45), async {
            loop {
                let task = queue.snapshot().tasks.remove(0);
                assert!(
                    task.status == Status::Waiting || task.status.running(),
                    "{:?}: {:?}",
                    task.status,
                    task.error
                );
                if task.status.running() && task.progress.is_some_and(|progress| progress >= 1.0) {
                    if let Ok(entries) = fs::read_dir(staging_dir(&task)) {
                        let partial = entries
                            .filter_map(Result::ok)
                            .map(|entry| entry.path())
                            .find(|path| {
                                path.extension()
                                    .is_some_and(|extension| extension == "part")
                                    && path.metadata().is_ok_and(|metadata| metadata.len() > 0)
                            });
                        if let Some(part) = partial {
                            break (task, part);
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let wait = queue.begin_shutdown().unwrap();
        tokio::time::timeout(wait, async {
            while queue.has_workers() {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let offset = part.metadata().unwrap().len();
        assert!(
            offset > 0 && offset < fixture.metadata().unwrap().len(),
            "partial bytes: {offset}"
        );
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        let restored = queue.snapshot().tasks.remove(0);
        assert_eq!(restored.id, before.id);
        assert_eq!(restored.status, Status::Waiting);
        let previous_progress = before.progress.unwrap();
        let recovered_progress = restored.progress.expect("checkpoint must include progress");
        assert!(
            recovered_progress + 0.000_001 >= previous_progress,
            "progress decreased from {previous_progress} to {recovered_progress}"
        );
        assert_eq!(staging_dir(&restored), staging_dir(&before));
        queue.kick();
        tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let task = queue.snapshot().tasks.remove(0);
                assert_ne!(task.status, Status::Failed, "{:?}", task.error);
                if task.status == Status::Done {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let output = queue.output_path(&restored.id).unwrap();
        assert!(fs::read(output).unwrap() == fs::read(fixture).unwrap());
        let response = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{base}/transfer-stats?run={run}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let stats =
            serde_json::from_str::<serde_json::Value>(&response.text().await.unwrap()).unwrap();
        let ranges = stats["throttled"]["ranges"].as_array().unwrap();
        assert_eq!(ranges.len(), 2, "{stats}");
        assert_eq!(ranges[1], format!("bytes={offset}-"));
    });
}
