use super::*;
use crate::{network_retry::Reason, smoke::options};

fn settings(root: &Path) -> Settings {
    Settings {
        destination: root.join("downloads").to_string_lossy().into_owned(),
        concurrency: 1,
        connection: crate::connection::Connection {
            direct: true,
            ..Default::default()
        },
        transcription: Default::default(),
        folder_by: Default::default(),
    }
}

#[test]
fn network_retry_caps_automatic_attempts_and_counts_only_final_failure() {
    let root = tempfile::tempdir().unwrap();
    let queue = Queue::open(
        &root.path().join("queue.sqlite3"),
        settings(root.path()),
        Tools::discover(root.path(), root.path().join("cache")),
    )
    .unwrap();
    queue.set_paused(true).unwrap();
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
    let id = queue.snapshot().tasks[0].id.clone();
    let failure = || {
        let task = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            let task = &mut next.tasks[0];
            task.status = Status::Downloading;
            task.progress = Some(35.0);
            let task = task.clone();
            runtime.commit(next).unwrap();
            runtime.workers.insert(
                id.clone(),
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
            task
        };
        queue.progress(&id, Update::NetworkFailure(Reason::Timeout));
        queue.finish(&task, Err("The read operation timed out".into()), false);
        queue.snapshot()
    };
    for attempt in [1, 2] {
        let snapshot = failure();
        let task = &snapshot.tasks[0];
        assert_eq!(task.status, Status::Waiting);
        assert_eq!(task.progress, Some(35.0));
        let retry = task.network_retry.unwrap();
        assert_eq!(retry.attempt, attempt);
        assert_eq!(retry.reason, Reason::Timeout);
        let now = now_seconds();
        assert!(!ready_to_start(task, &snapshot.site_limits, now));
        assert_eq!(
            snapshot.download_batches[task.batch_id.as_ref().unwrap()].failures,
            0
        );
        if attempt == 1 {
            queue.action(&id, "pause").unwrap();
            assert_eq!(queue.snapshot().tasks[0].status, Status::Paused);
            queue.action(&id, "resume").unwrap();
            assert_eq!(queue.snapshot().tasks[0].network_retry, Some(retry));
        }
        queue.action(&id, "retry_network_now").unwrap();
        assert!(queue.snapshot().tasks[0].network_retry.unwrap().at <= now_seconds());
    }
    let snapshot = failure();
    let task = &snapshot.tasks[0];
    assert_eq!(task.status, Status::Failed);
    assert!(task.network_retry.is_none());
    assert_eq!(
        task.diagnostics.as_ref().unwrap().retryable_network,
        Some(Reason::Timeout)
    );
    assert_eq!(
        snapshot.download_batches[task.batch_id.as_ref().unwrap()].failures,
        1
    );
    assert_eq!(task.error.as_deref(), Some("连接超时"));

    let mut settings = queue.settings();
    settings.connection.auto_retry_downloads = false;
    queue.save_settings(settings).unwrap();
    queue.action(&id, "retry").unwrap();
    let snapshot = failure();
    assert_eq!(snapshot.tasks[0].status, Status::Failed);
    assert!(snapshot.tasks[0].network_retry.is_none());
    let other = {
        let mut runtime = queue.state.lock().unwrap();
        let mut updated = runtime.snapshot.clone();
        let task = &mut updated.tasks[1];
        apply_task_failure(task, TraceBuilder::default(), "No space left on device");
        let other = task.id.clone();
        runtime.commit(updated).unwrap();
        other
    };
    let selected = vec![id.clone(), other, "no-longer-in-queue".into()];
    let report = queue
        .apply_selection(&selected, SelectionAction::RetryNetwork)
        .unwrap();
    assert_eq!((report.applied, report.skipped), (1, 2));
    let updated = queue.snapshot();
    assert_eq!(updated.tasks[0].status, Status::Waiting);
    assert!(updated.tasks[0].diagnostics.is_none());
    assert_eq!(updated.tasks[0].progress, Some(35.0));
    assert_eq!(updated.tasks[1].status, Status::Failed);
    let batch_id = updated.tasks[0].batch_id.as_ref().unwrap();
    assert_eq!(
        updated.download_batches[batch_id].failures,
        snapshot.download_batches[batch_id].failures
    );
}

#[test]
#[ignore = "requires bundled tools and the local transfer fixture"]
fn network_retry_resumes_real_partial_download_after_reopening_the_queue() {
    tauri::async_runtime::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let run = Uuid::new_v4();
        let settings = settings(root.path());
        let tools = Tools::discover(&resources, root.path().join("cache"));
        let database = root.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let mut recipe = options(Mode::Video);
        recipe.transfer.retries = Some(1);
        let first = MediaItem {
            url: format!("{base}/transfer-queue-interrupt.html?run={run}"),
            ..tests::media(1)
        };
        queue.enqueue(vec![first], recipe.clone()).unwrap();
        let (task, retry) = tokio::time::timeout(Duration::from_secs(25), async {
            loop {
                let task = queue.snapshot().tasks.remove(0);
                if let Some(retry) = task.network_retry {
                    assert_eq!(task.status, Status::Waiting);
                    break (task, retry);
                }
                assert_ne!(task.status, Status::Failed, "{:?}", task.error);
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(retry.attempt, 1);
        assert_eq!(retry.reason, Reason::ServiceUnavailable);
        assert!(!queue.has_workers());
        let part = fs::read_dir(staging_dir(&task))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "part"))
            .unwrap();
        let offset = part.metadata().unwrap().len();
        assert!(offset > 0);

        queue.set_paused(true).unwrap();
        drop(queue);
        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.snapshot().tasks[0].network_retry, Some(retry));
        assert_eq!(part.metadata().unwrap().len(), offset);
        let peer = MediaItem {
            url: format!("{base}/transfer-site-peer.html?run={run}"),
            ..tests::media(2)
        };
        queue.enqueue(vec![peer], recipe).unwrap();
        queue.set_paused(false).unwrap();
        tokio::time::timeout(Duration::from_secs(40), async {
            loop {
                let snapshot = queue.snapshot();
                assert!(
                    snapshot
                        .tasks
                        .iter()
                        .all(|task| task.status != Status::Failed),
                    "{:?}",
                    snapshot
                        .tasks
                        .iter()
                        .map(|task| &task.error)
                        .collect::<Vec<_>>()
                );
                if snapshot
                    .tasks
                    .iter()
                    .all(|task| task.status == Status::Done)
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
            }
        })
        .await
        .unwrap();
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks[0].id, task.id);
        assert!(snapshot.tasks[0].network_retry.is_none());
        let output = fs::read(queue.output_path(&task.id).unwrap()).unwrap();
        let peer = fs::read(queue.output_path(&snapshot.tasks[1].id).unwrap()).unwrap();
        assert_eq!(output, peer);

        let reply = reqwest::Client::builder()
            .no_proxy()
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
        let stats: Value = serde_json::from_str(&reply).unwrap();
        let interrupted = &stats["queue-interrupt"];
        let requests = interrupted["attemptTimes"].as_array().unwrap();
        assert_eq!(requests.len(), 3, "{stats}");
        assert_eq!(interrupted["ranges"][2], format!("bytes={offset}-"));
        let retry_at = requests[2].as_f64().unwrap();
        assert!(retry_at - requests[1].as_f64().unwrap() >= 13.0, "{stats}");
        assert!(
            stats["site-peer"]["attemptTimes"][0].as_f64().unwrap() < retry_at,
            "{stats}"
        );
    });
}
