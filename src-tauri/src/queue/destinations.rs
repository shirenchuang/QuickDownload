use super::*;
use crate::output_folders::DestinationCheck;

const RETRY_SECONDS: u64 = 5;
const MAX_CHECKS: usize = 8;

#[derive(Clone, Copy)]
pub(super) enum DestinationState {
    Checking,
    Available,
    Unavailable(u64),
}

impl Queue {
    pub(super) fn check_waiting_destinations(&self, runtime: &mut Runtime, now: u64) {
        let scheduled = ordered_batch_heads(&runtime.snapshot);
        let mut targets = HashSet::new();
        let order = runtime
            .snapshot
            .tasks
            .iter()
            .filter_map(|task| {
                if !ready_to_start(task, &runtime.snapshot.site_limits, now)
                    || stopped_batch(task, &runtime.snapshot.download_batches)
                    || !next_in_batch_order(task, &scheduled)
                {
                    return None;
                }
                DestinationCheck::for_task(task)
            })
            .filter(|target| targets.insert(target.clone()))
            .collect::<Vec<_>>();
        runtime.destination_checks.retain(|target, state| {
            targets.contains(target) || matches!(state, DestinationState::Checking)
        });
        let running = runtime
            .destination_checks
            .values()
            .filter(|state| matches!(state, DestinationState::Checking))
            .count();
        let due = order
            .into_iter()
            .filter(|target| match runtime.destination_checks.get(target) {
                None => true,
                Some(DestinationState::Unavailable(at)) => *at <= now,
                _ => false,
            })
            .take(MAX_CHECKS.saturating_sub(running))
            .collect::<Vec<_>>();
        for target in due {
            runtime
                .destination_checks
                .insert(target.clone(), DestinationState::Checking);
            let state = Arc::downgrade(&self.state);
            let tools = self.tools.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let available = target.available();
                let Some(state) = state.upgrade() else { return };
                let queue = Queue { state, tools };
                queue.finish_destination_check(target, available);
            });
        }
    }

    fn finish_destination_check(&self, target: DestinationCheck, available: bool) {
        let mut runtime = self.state.lock().expect("queue lock");
        if !matches!(
            runtime.destination_checks.get(&target),
            Some(DestinationState::Checking)
        ) {
            return;
        }
        runtime.destination_checks.insert(
            target.clone(),
            if available {
                DestinationState::Available
            } else {
                DestinationState::Unavailable(now_seconds() + RETRY_SECONDS)
            },
        );
        let mut next = runtime.snapshot.clone();
        let mut dirty = false;
        for task in next
            .tasks
            .iter_mut()
            .filter(|task| task.status == Status::Waiting)
        {
            if task.waiting_for_destination == available
                && DestinationCheck::for_task(task).as_ref() == Some(&target)
            {
                task.waiting_for_destination = !available;
                dirty = true;
            }
        }
        if dirty {
            if let Err(error) = runtime.commit(next) {
                eprintln!("{error}");
            }
        }
        drop(runtime);
        self.kick();
    }

    pub(super) fn destination_disconnected(runtime: &mut Runtime, task: &Task) {
        if let Some(target) = DestinationCheck::for_task(task) {
            if !matches!(
                runtime.destination_checks.get(&target),
                Some(DestinationState::Checking)
            ) {
                runtime.destination_checks.insert(
                    target,
                    DestinationState::Unavailable(now_seconds() + RETRY_SECONDS),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::DownloadArtifacts;
    use crate::smoke::options;

    async fn wait_for(queue: &Queue, condition: impl Fn(&Snapshot) -> bool) -> Snapshot {
        tokio::time::timeout(Duration::from_secs(24), async {
            loop {
                let snapshot = queue.snapshot();
                if condition(&snapshot) {
                    return snapshot;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{:?}", queue.snapshot().tasks))
    }

    #[test]
    #[ignore = "requires bundled tools and the local media fixture"]
    fn missing_destination_waits_while_other_downloads_run_and_resumes_after_restart() {
        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let url = std::env::var("QD_TEST_BASE_URL").unwrap();
            let database = temp.path().join("queue.sqlite3");
            let tools = Tools::discover(&resources, temp.path().join("cache"));
            let settings = Settings {
                destination: temp.path().join("other").to_string_lossy().into_owned(),
                folder_by: FolderBy::Flat,
                concurrency: 1,
                connection: crate::connection::Connection {
                    direct: true,
                    ..Default::default()
                },
                transcription: Default::default(),
            };
            let selected = temp.path().join("project");
            let detached = temp.path().join("detached");
            fs::create_dir(&selected).unwrap();
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            let media = tools
                .analyze(vec![format!("{url}/page.html")], &settings.connection)
                .await
                .unwrap()
                .items
                .remove(0);
            let second = MediaItem {
                url: format!("{url}/page.html?second=1"),
                media_id: None,
                ..media.clone()
            };
            queue
                .enqueue_items(
                    vec![media.clone(), second],
                    options(Mode::Video),
                    Some(&selected),
                    None,
                    false,
                    BatchOptions {
                        failure_limit: Some(1),
                        ..Default::default()
                    },
                )
                .unwrap();
            queue.enqueue(vec![media], options(Mode::Video)).unwrap();
            fs::rename(&selected, &detached).unwrap();
            queue.set_paused(false).unwrap();
            let waiting = wait_for(&queue, |snapshot| {
                snapshot.tasks[0].waiting_for_destination
                    && snapshot.tasks[1].waiting_for_destination
                    && snapshot.tasks[2].status == Status::Done
            })
            .await;
            let task = &waiting.tasks[0];
            let batch_id = task.batch_id.as_ref().unwrap();
            assert_eq!(task.status, Status::Waiting);
            assert!(task.error.is_none());
            assert_eq!(waiting.download_batches[batch_id].failures, 0);
            assert!(!selected.exists());
            queue.set_paused(true).unwrap();
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            assert!(queue.snapshot().tasks[0].waiting_for_destination);
            queue.set_paused(false).unwrap();
            wait_for(&queue, |_| {
                matches!(
                    queue
                        .state
                        .lock()
                        .unwrap()
                        .destination_checks
                        .get(&DestinationCheck::Directory(selected.clone())),
                    Some(DestinationState::Unavailable(_))
                )
            })
            .await;
            fs::rename(&detached, &selected).unwrap();
            let saved = wait_for(&queue, |snapshot| {
                snapshot
                    .tasks
                    .iter()
                    .all(|task| task.status == Status::Done)
            })
            .await;
            assert_eq!(saved.download_batches[batch_id].failures, 0);
            assert!(!saved.tasks[0].waiting_for_destination);
            assert!(
                Path::new(saved.tasks[0].output_path.as_deref().unwrap()).starts_with(&selected)
            );
        });
    }

    #[test]
    fn staged_output_and_archive_survive_a_disconnect_and_task_pause() {
        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let database = temp.path().join("queue.sqlite3");
            let tools = Tools::discover(temp.path(), temp.path().join("cache"));
            let settings = Settings {
                destination: temp.path().join("default").to_string_lossy().into_owned(),
                folder_by: FolderBy::Flat,
                concurrency: 2,
                connection: Default::default(),
                transcription: Default::default(),
            };
            let selected = temp.path().join("project");
            let detached = temp.path().join("detached");
            fs::create_dir(&selected).unwrap();
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            let (id, task) = {
                let mut rt = queue.state.lock().unwrap();
                let mut next = rt.snapshot.clone();
                let item = MediaItem {
                    url: "https://example.invalid/no-network-needed".into(),
                    title: "暂存成品".into(),
                    ..crate::queue::tests::media(1)
                };
                let mut task = new_task(
                    item,
                    options(Mode::Video),
                    selected.clone(),
                    &mut Reservations::default(),
                )
                .unwrap();
                task.require_existing_destination = true;
                task.status = Status::Downloading;
                next.tasks.push(task.clone());
                rt.commit(next).unwrap();
                (task.id.clone(), task)
            };
            let name = "来自移动硬盘.mp4";
            let staging = staging_dir(&task);
            fs::create_dir_all(&staging).unwrap();
            fs::write(staging.join(name), b"already downloaded bytes").unwrap();
            fs::rename(&selected, &detached).unwrap();
            queue.finish(
                &task,
                Ok(DownloadOutcome::Published(DownloadArtifacts {
                    entries: vec!["youtube saved-before-disconnect".into()],
                    media_files: vec![name.into()],
                    audio_files: Vec::new(),
                    subtitle_files: Vec::new(),
                    publication_time: None,
                    media_issues: vec![crate::media_fixup::Issue::Timestamps],
                    missing_attachments: Vec::new(),
                    missing_subtitle_tracks: Vec::new(),
                    video_audio: Default::default(),
                })),
                true,
            );
            assert!(queue.snapshot().tasks[0].publish_pending);
            assert!(queue.snapshot().tasks[0].waiting_for_destination);
            assert_eq!(queue.archive_info().unwrap().count, 0);
            queue.action(&id, "pause").unwrap();
            drop(queue);

            fs::rename(&detached, &selected).unwrap();
            let queue = Queue::open(&database, settings, tools).unwrap();
            queue.set_paused(false).unwrap();
            assert_eq!(queue.snapshot().tasks[0].status, Status::Paused);
            assert!(staging.join(name).is_file());
            queue.action(&id, "resume").unwrap();
            let saved = wait_for(&queue, |snapshot| snapshot.tasks[0].status == Status::Done).await;
            assert_eq!(
                fs::read(saved.tasks[0].output_path.as_deref().unwrap()).unwrap(),
                b"already downloaded bytes"
            );
            assert_eq!(
                saved.tasks[0].media_issues,
                [crate::media_fixup::Issue::Timestamps]
            );
            assert!(!saved.tasks[0].publish_pending);
            assert!(!staging.exists());
            assert_eq!(queue.archive_info().unwrap().count, 1);
        });
    }
}
