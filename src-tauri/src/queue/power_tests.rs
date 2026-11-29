use super::*;
use crate::{network_retry, smoke::options};

#[test]
fn sleep_prevention_follows_queue_work_and_survives_reopen() {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("queue.sqlite3");
    let settings = Settings {
        destination: root.path().join("downloads").to_string_lossy().into_owned(),
        concurrency: 1,
        connection: Default::default(),
        transcription: Default::default(),
        folder_by: Default::default(),
    };
    let tools = Tools::discover(root.path(), root.path().join("cache"));
    let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
    let now = now_seconds();
    assert!(!queue.snapshot().prevent_idle_sleep);
    queue.set_prevent_idle_sleep(true).unwrap();
    assert!(!queue.state.lock().unwrap().needs_sleep_prevention(now));
    queue.set_paused(true).unwrap();
    queue
        .enqueue_items(
            vec![tests::media(1), tests::media(2)],
            options(Mode::Video),
            None,
            Some(now + 600),
            false,
            BatchOptions {
                failure_limit: Some(1),
                ..Default::default()
            },
        )
        .unwrap();
    drop(queue);
    let queue = Queue::open(&database, settings, tools).unwrap();
    assert!(queue.snapshot().prevent_idle_sleep);
    assert!(queue
        .snapshot_update(None)
        .1
        .unwrap()
        .sleep_request
        .is_none());

    let mut runtime = queue.state.lock().unwrap();
    runtime.snapshot.paused = false;
    assert!(!runtime.needs_sleep_prevention(now));
    let retry = network_retry::Retry::next(None, network_retry::Reason::Timeout, now).unwrap();
    runtime.snapshot.tasks[0].network_retry = Some(retry);
    assert!(!runtime.needs_sleep_prevention(now));
    runtime.snapshot.tasks[0].scheduled_at = None;
    assert!(runtime.needs_sleep_prevention(now));
    assert!(!runtime.needs_sleep_prevention(now - 90));
    runtime.snapshot.tasks[0].waiting_for_destination = true;
    assert!(!runtime.needs_sleep_prevention(now));
    runtime.snapshot.tasks[0].waiting_for_destination = false;

    let site = site_limits::site_for_task(&runtime.snapshot.tasks[0]).unwrap();
    site_limits::record(&mut runtime.snapshot.site_limits, &site, now);
    assert!(!runtime.needs_sleep_prevention(now));
    runtime.snapshot.site_limits.clear();

    let batch = runtime.snapshot.tasks[0].batch_id.clone().unwrap();
    runtime
        .snapshot
        .download_batches
        .get_mut(&batch)
        .unwrap()
        .failures = 1;
    assert!(!runtime.needs_sleep_prevention(now));
    runtime
        .snapshot
        .download_batches
        .get_mut(&batch)
        .unwrap()
        .failures = 0;
    runtime.snapshot.paused = true;
    assert!(!runtime.needs_sleep_prevention(now));

    // Pausing new work must not drop a request while an existing worker is saving.
    let id = runtime.snapshot.tasks[0].id.clone();
    runtime.workers.insert(
        id,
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
    assert!(runtime.needs_sleep_prevention(now));
    runtime.stopping = true;
    assert!(!runtime.needs_sleep_prevention(now));
}
