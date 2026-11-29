use super::*;
use crate::automatic_transcription::{Options, QueuedSkip, QueuedTarget, QueuedUpdate, State};

fn pending(task: &Task) -> bool {
    task.status == Status::Done
        && task.output_path.is_some()
        && task.options.after_download_transcription.is_some()
        && task.automatic_transcription.is_none()
}

impl Queue {
    pub(crate) fn set_queued_transcription(
        &self,
        targets: Vec<QueuedTarget>,
        options: Option<Options>,
    ) -> Result<QueuedUpdate, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return Err("应用正在退出，请稍后再设置转写。".into());
        }
        if targets.is_empty() {
            return Err("请选择下载任务。".into());
        }
        let mut next = runtime.snapshot.clone();
        let mut by_id: HashMap<_, _> = next
            .tasks
            .iter_mut()
            .map(|task| (task.id.clone(), task))
            .collect();
        let mut seen = HashSet::new();
        let mut receipt = QueuedUpdate::default();
        for target in targets {
            if !seen.insert(target.id.clone()) {
                continue;
            }
            let Some(task) = by_id.get_mut(&target.id) else {
                receipt.skipped.push(QueuedSkip {
                    id: target.id,
                    title: "已移出的任务".into(),
                    reason: "任务已从队列移出。".into(),
                });
                continue;
            };
            let cancelled = matches!(task.automatic_transcription, Some(State::Cancelled));
            let can_edit_cancelled = cancelled
                && (task.status != Status::Done
                    || (target.was_cancelled
                        && task.automatic_transcription_checkpoints.is_empty()));
            let eligible_state = matches!(
                task.status,
                Status::Waiting
                    | Status::Paused
                    | Status::Downloading
                    | Status::Processing
                    | Status::Limited
            ) || (task.status == Status::Done && task.output_path.is_some());
            let reason = if runtime.moving_tasks.contains(&task.id) {
                Some("正在更换保存位置，请稍后再设置。")
            } else if !eligible_state {
                Some("下载状态已变化，请先处理原任务。")
            } else if !task.options.wants_video() && task.options.mode != Mode::Audio {
                Some("此任务会保存字幕或附属文件，请选择视频或音频任务。")
            } else if task.automatic_transcription.is_some() && !can_edit_cancelled {
                Some("转写已开始或已有结果，可从「转写任务」查看。")
            } else if task.options.after_download_transcription == options && !cancelled {
                receipt.unchanged += 1;
                continue;
            } else if task.options.after_download_transcription != target.expected
                || cancelled != target.was_cancelled
            {
                Some("转写设置已变化，请重新打开后核对。")
            } else {
                None
            };
            if let Some(reason) = reason {
                receipt.skipped.push(QueuedSkip {
                    id: target.id,
                    title: task.item.title.clone(),
                    reason: reason.into(),
                });
                continue;
            }
            // The transfer worker keeps its existing recipe and part files. The transcription
            // scheduler reads this setting from the published task once the transfer has finished.
            task.options.after_download_transcription = options;
            task.automatic_transcription = None;
            receipt.updated += 1;
            if options.is_some() && task.status == Status::Done {
                receipt.ready_now += 1;
            }
        }
        if receipt.updated > 0 {
            runtime.commit(next)?;
        }
        Ok(receipt)
    }

    pub(crate) fn resume_automatic_transcription(
        &self,
        id: &str,
        original_language: bool,
    ) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return Err("应用正在退出，请重开后继续转写。".into());
        }
        let mut next = runtime.snapshot.clone();
        let task = next
            .tasks
            .iter_mut()
            .find(|task| task.id == id && task.options.after_download_transcription.is_some())
            .ok_or("找不到所选转写任务。")?;
        match &task.automatic_transcription {
            Some(State::Failed { .. } | State::Interrupted | State::Cancelled) => {
                if task.status == Status::Done && task.output_path.is_none() {
                    return Err("找不到原成品，请在任务详情中重新关联文件。".into());
                }
                if original_language {
                    let changed = task.status == Status::Done
                        && task
                            .options
                            .after_download_transcription
                            .as_mut()
                            .is_some_and(Options::keep_original_language);
                    if !changed {
                        return Err("这项任务没有可切换的转写语言。".into());
                    }
                }
                task.automatic_transcription = None;
                task.automatic_transcription_progress = None;
                runtime.commit(next)
            }
            None | Some(State::Running) if original_language => {
                Err("这项转写已排队或正在处理。".into())
            }
            None | Some(State::Running) => Ok(()),
            Some(State::Finished) => Err("这项自动转写已完成，可在「转写版本」查看结果。".into()),
        }
    }

    pub(crate) fn next_automatic_transcription(&self) -> Option<(String, Options)> {
        let runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return None;
        }
        let task = runtime
            .snapshot
            .tasks
            .iter()
            .filter(|task| pending(task))
            .min_by_key(|task| task.completed_at)?;
        Some((task.id.clone(), task.options.after_download_transcription?))
    }

    pub(crate) fn claim_automatic_transcription(&self, id: &str) -> Result<bool, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        if runtime.stopping {
            return Ok(false);
        }
        let Some(index) = runtime
            .snapshot
            .tasks
            .iter()
            .position(|task| task.id == id && pending(task))
        else {
            return Ok(false);
        };
        let mut next = runtime.snapshot.clone();
        next.tasks[index].automatic_transcription = Some(State::Running);
        runtime.commit(next)?;
        Ok(true)
    }

    pub(crate) fn update_automatic_transcription_progress(
        &self,
        id: &str,
        progress: crate::batch_transcription::Progress,
    ) {
        let mut runtime = self.state.lock().expect("queue lock");
        if let Some(task) = runtime.snapshot.tasks.iter_mut().find(|task| {
            task.id == id && matches!(task.automatic_transcription, Some(State::Running))
        }) {
            task.automatic_transcription_progress = Some(progress);
        }
    }

    pub(crate) fn finish_automatic_transcription(
        &self,
        id: &str,
        result: State,
    ) -> Result<(), String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        if let Some(task) = next.tasks.iter_mut().find(|task| {
            task.id == id && matches!(task.automatic_transcription, Some(State::Running))
        }) {
            task.automatic_transcription = Some(result);
            task.automatic_transcription_progress = None;
            runtime.commit(next)?;
        }
        Ok(())
    }

    pub(crate) fn cancel_automatic_transcription(&self, id: &str) -> Result<bool, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let mut next = runtime.snapshot.clone();
        let task = next
            .tasks
            .iter_mut()
            .find(|task| task.id == id && task.options.after_download_transcription.is_some())
            .ok_or("找不到所选转写任务。")?;
        match &task.automatic_transcription {
            Some(State::Running) => Ok(true),
            Some(_) => Ok(false),
            None => {
                task.automatic_transcription = Some(State::Cancelled);
                runtime.commit(next)?;
                Ok(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::tests::{media, paused_queue};

    #[test]
    fn configures_queued_transcription_in_place_and_respects_later_changes() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let scheduled = now_seconds() + 3600;
        queue
            .enqueue_items(
                vec![media(1), media(2), media(3)],
                DownloadOptions::default(),
                None,
                Some(scheduled),
                false,
                BatchOptions {
                    failure_limit: Some(2),
                    ..Default::default()
                },
            )
            .unwrap();
        queue
            .enqueue(
                vec![media(4)],
                DownloadOptions {
                    mode: Mode::Subs,
                    ..Default::default()
                },
            )
            .unwrap();
        let tasks = {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            next.tasks[0].status = Status::Paused;
            next.tasks[0].progress = Some(28.0);
            next.tasks[1].status = Status::Done;
            next.tasks[1].output_path = Some("/saved/complete.mp4".into());
            next.tasks[1].completed_at = Some(now_seconds());
            next.tasks[2].status = Status::Done;
            next.tasks[2].output_path = Some("/saved/started.mp4".into());
            next.tasks[2].automatic_transcription = Some(State::Running);
            let tasks = next.tasks.clone();
            runtime.commit(next).unwrap();
            tasks
        };
        let stage = staging_dir(&tasks[0]);
        fs::create_dir_all(&stage).unwrap();
        let part = stage.join("download.mp4.part");
        fs::write(&part, b"existing download data").unwrap();
        let desired = serde_json::from_value(json!({
            "output": "srt", "translateToChinese": false
        }))
        .unwrap();
        let target = |id: &str| QueuedTarget {
            id: id.into(),
            expected: None,
            was_cancelled: false,
        };
        let ids = || {
            tasks
                .iter()
                .map(|task| target(&task.id))
                .chain([target("missing")])
                .collect()
        };
        let receipt = queue
            .set_queued_transcription(ids(), Some(desired))
            .unwrap();
        assert_eq!(
            (receipt.updated, receipt.ready_now, receipt.skipped.len()),
            (2, 1, 3)
        );
        assert_eq!(queue.next_automatic_transcription().unwrap().0, tasks[1].id);
        let stale = queue
            .set_queued_transcription(vec![target(&tasks[0].id)], None)
            .unwrap();
        assert_eq!(stale.skipped.len(), 1);
        assert_eq!(stale.updated, 0);
        let repeated = queue
            .set_queued_transcription(vec![target(&tasks[0].id)], Some(desired))
            .unwrap();
        assert_eq!(repeated.unchanged, 1);
        let before = &tasks[0];
        let updated = queue.snapshot().tasks.remove(0);
        assert_eq!(updated.id, before.id);
        assert_eq!(updated.status, Status::Paused);
        assert_eq!(updated.scheduled_at, Some(scheduled));
        assert_eq!(updated.batch_id, before.batch_id);
        assert_eq!(updated.destination, before.destination);
        assert_eq!(updated.progress, Some(28.0));
        assert_eq!(staging_dir(&updated), stage);
        assert_eq!(fs::read(&part).unwrap(), b"existing download data");
        drop(queue);

        let queue = paused_queue(root.path());
        assert_eq!(
            queue.snapshot().tasks[0]
                .options
                .after_download_transcription,
            Some(desired)
        );
        let cleared = queue
            .set_queued_transcription(
                vec![QueuedTarget {
                    id: before.id.clone(),
                    expected: Some(desired),
                    was_cancelled: false,
                }],
                None,
            )
            .unwrap();
        assert_eq!(cleared.updated, 1);
        assert_eq!(
            queue.snapshot().tasks[0]
                .options
                .after_download_transcription,
            None
        );
        assert_eq!(fs::read(part).unwrap(), b"existing download data");
    }

    #[test]
    fn starts_only_published_tasks_and_keeps_waiting_and_interrupted_jobs_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let mut recipe = DownloadOptions::default();
        recipe.after_download_transcription = Some(
            serde_json::from_value(json!({
                "output": "srt", "translateToChinese": false
            }))
            .unwrap(),
        );
        queue
            .enqueue(vec![media(1), media(2), media(3)], recipe)
            .unwrap();
        let tasks = queue.snapshot().tasks;
        assert!(queue.next_automatic_transcription().is_none());
        assert!(!queue.claim_automatic_transcription(&tasks[0].id).unwrap());
        assert!(!queue.cancel_automatic_transcription(&tasks[0].id).unwrap());
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for (index, task) in next.tasks.iter_mut().enumerate() {
                task.status = Status::Done;
                task.completed_at = Some(index as u64);
                task.output_path = Some(format!("/saved/{index}.mp4"));
            }
            runtime.commit(next).unwrap();
        }
        assert_eq!(queue.next_automatic_transcription().unwrap().0, tasks[1].id);
        assert!(queue.claim_automatic_transcription(&tasks[1].id).unwrap());
        assert!(!queue.claim_automatic_transcription(&tasks[1].id).unwrap());
        assert_eq!(queue.next_automatic_transcription().unwrap().0, tasks[2].id);
        drop(queue);

        let queue = paused_queue(root.path());
        let reopened = queue.snapshot().tasks;
        assert!(matches!(
            reopened[0].automatic_transcription,
            Some(State::Cancelled)
        ));
        assert!(matches!(
            reopened[1].automatic_transcription,
            Some(State::Interrupted)
        ));
        assert_eq!(
            queue.next_automatic_transcription().unwrap().0,
            reopened[2].id
        );
        assert!(queue
            .claim_automatic_transcription(&reopened[2].id)
            .unwrap());
        queue
            .finish_automatic_transcription(&reopened[2].id, State::Finished)
            .unwrap();
        assert!(queue.next_automatic_transcription().is_none());
    }

    #[test]
    fn only_reuses_a_recorded_version_when_its_source_and_output_are_available() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let task = completed_task(&queue);
        let folder = published_dir(&task);
        let source = folder.join("第一课.mp4");
        let output = folder.join("第一课 - 转写.srt");
        fs::write(&source, b"original bytes").unwrap();
        fs::write(&output, b"captions").unwrap();
        assert!(queue.claim_automatic_transcription(&task.id).unwrap());
        let stamp =
            crate::automatic_transcription::SourceStamp::from_metadata(&source.metadata().unwrap());
        queue
            .record_transcription_files(
                &task.id,
                crate::model::TranscriptionSource {
                    name: "第一课.mp4".into(),
                    stamp,
                    audio_stream: None,
                },
                &source,
                &[&output],
                true,
                None,
            )
            .unwrap();
        let has_checkpoint = || {
            let task = queue.finished_task(&task.id).unwrap();
            crate::output_inventory::available_transcription_checkpoints(&task)
                .contains("第一课.mp4")
        };
        assert!(has_checkpoint());
        let mut legacy = queue.finished_task(&task.id).unwrap();
        legacy.transcription_sources.clear();
        assert_eq!(
            crate::output_inventory::transcription_clip_source(
                &legacy,
                "第一课 - 转写.srt",
                "第一课.mp4"
            )
            .unwrap(),
            source
        );
        fs::write(&source, b"different video bytes").unwrap();
        assert!(!has_checkpoint());
        let stamp =
            crate::automatic_transcription::SourceStamp::from_metadata(&source.metadata().unwrap());
        queue
            .record_transcription_files(
                &task.id,
                crate::model::TranscriptionSource {
                    name: "第一课.mp4".into(),
                    stamp,
                    audio_stream: None,
                },
                &source,
                &[&output],
                true,
                None,
            )
            .unwrap();
        assert_eq!(
            queue
                .finished_task(&task.id)
                .unwrap()
                .transcription_files
                .len(),
            1
        );
        assert!(has_checkpoint());
        fs::remove_file(output).unwrap();
        assert!(!has_checkpoint());
    }

    #[test]
    fn resumes_failed_automatic_translation_in_the_original_language() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let task = completed_task(&queue);
        let translated = serde_json::from_value(json!({
            "output": "softMp4", "translateToChinese": true, "bilingual": true
        }))
        .unwrap();
        queue
            .set_queued_transcription(
                vec![QueuedTarget {
                    id: task.id.clone(),
                    expected: task.options.after_download_transcription,
                    was_cancelled: false,
                }],
                Some(translated),
            )
            .unwrap();
        assert!(queue.claim_automatic_transcription(&task.id).unwrap());
        assert!(queue
            .resume_automatic_transcription(&task.id, true)
            .is_err());
        let folder = published_dir(&task);
        let source = folder.join("第一课.mp4");
        let output = folder.join("第一课 - 双语转写.mp4");
        fs::write(&source, "原片").unwrap();
        fs::write(&output, "双语成品").unwrap();
        let stamp =
            crate::automatic_transcription::SourceStamp::from_metadata(&source.metadata().unwrap());
        queue
            .record_transcription_files(
                &task.id,
                crate::model::TranscriptionSource {
                    name: "第一课.mp4".into(),
                    stamp,
                    audio_stream: None,
                },
                &source,
                &[&output],
                true,
                None,
            )
            .unwrap();
        queue
            .finish_automatic_transcription(
                &task.id,
                State::Failed {
                    error: "翻译服务不可用".into(),
                },
            )
            .unwrap();
        queue
            .resume_automatic_transcription(&task.id, true)
            .unwrap();
        drop(queue);

        let queue = paused_queue(root.path());
        let (next_id, next_options) = queue.next_automatic_transcription().unwrap();
        assert_eq!(next_id, task.id);
        assert_eq!(
            serde_json::to_value(next_options).unwrap(),
            json!({
                "output": "softMp4", "translateToChinese": false
            })
        );
        let task = queue.finished_task(&task.id).unwrap();
        assert!(
            crate::output_inventory::available_transcription_checkpoints(&task)
                .contains("第一课.mp4")
        );
        assert_eq!(fs::read_to_string(output).unwrap(), "双语成品");
    }

    fn completed_task(queue: &Queue) -> Task {
        let recipe = DownloadOptions {
            after_download_transcription: Some(
                serde_json::from_value(json!({
                    "output": "srt", "translateToChinese": false
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        queue.enqueue(vec![media(1)], recipe).unwrap();
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        let task = &mut next.tasks[0];
        let directory = published_dir(task);
        fs::create_dir_all(&directory).unwrap();
        task.media_files = ["第一课.mp4", "第二课.mp4", "第三课.mp4"]
            .map(str::to_owned)
            .to_vec();
        mark_completed(task, directory, &mut next.download_batches);
        let task = task.clone();
        runtime.commit(next).unwrap();
        task
    }

    #[test]
    #[ignore = "requires bundled tools, an installed Whisper model and a synthetic speech video"]
    fn resumes_an_interrupted_batch_and_recreates_only_missing_versions() {
        use crate::{
            batch_media, batch_transcription,
            merge_history_command::HistoryJobs,
            subtitle_translation::KeyStore,
            transcription::{self, Format, OutputOptions},
        };

        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let speech = PathBuf::from(std::env::var_os("QD_TRANSCRIPTION_RESUME_VIDEO").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let settings = Settings {
                destination: root.path().join("Downloads").to_string_lossy().into_owned(),
                concurrency: 2,
                folder_by: Default::default(),
                connection: Default::default(),
                transcription: transcription::TranscriptionSettings {
                    executable: Some(std::env::var("QD_WHISPER_TEST_CLI").unwrap()),
                    model: Some(std::env::var("QD_WHISPER_TEST_MODEL").unwrap()),
                    language: transcription::Language::En,
                    ..Default::default()
                },
            };
            let database = root.path().join("queue.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            let task = completed_task(&queue);
            let folder = published_dir(&task);
            for name in &task.media_files {
                fs::copy(&speech, folder.join(name)).unwrap();
            }
            assert!(queue.claim_automatic_transcription(&task.id).unwrap());
            let discovery = batch_media::discover(&queue, vec![task.id.clone()]).unwrap();
            assert_eq!(discovery.files.len(), 3);
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let (stop, cancel) = watch::channel(false);
            let receipt = batch_transcription::export(
                &queue,
                discovery
                    .files
                    .into_iter()
                    .map(|candidate| candidate.source)
                    .collect(),
                batch_transcription::ExportOptions {
                    destination: None,
                    automatic_completed: Some(0),
                    manual_job: None,
                    settings: &settings.transcription,
                    output: OutputOptions {
                        format: Format::Srt,
                        include_transcript: false,
                    },
                    video: None,
                    translator: None,
                    audio_stream: None,
                    ffmpeg,
                    ffprobe,
                    local: &HashMap::new(),
                },
                cancel,
                |progress| {
                    if progress.finished == 2
                        && progress.stage == batch_transcription::Stage::Inspect
                    {
                        stop.send_replace(true);
                    }
                },
            )
            .await
            .unwrap();
            assert!(matches!(receipt.automatic_result(), State::Cancelled));
            assert_eq!(receipt.files.len(), 2);
            let retained = &receipt.files[0];
            let retained_bytes = fs::read(retained).unwrap();
            let retained_stamp = retained.metadata().unwrap().modified().unwrap();
            fs::remove_file(&receipt.files[1]).unwrap();
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            assert!(matches!(
                queue
                    .finished_task(&task.id)
                    .unwrap()
                    .automatic_transcription,
                Some(State::Interrupted)
            ));
            assert_eq!(
                crate::output_inventory::available_transcription_checkpoints(
                    &queue.finished_task(&task.id).unwrap()
                )
                .len(),
                1
            );
            queue.resume_automatic_transcription(&task.id, false).unwrap();
            queue.resume_automatic_transcription(&task.id, false).unwrap();
            let jobs = HistoryJobs::default();
            crate::automatic_transcription::start(
                queue.clone(),
                jobs.clone(),
                KeyStore::new(root.path()),
            );
            let finished = tokio::time::timeout(Duration::from_secs(60), async {
                loop {
                    let current = queue.finished_task(&task.id).unwrap();
                    match &current.automatic_transcription {
                        Some(State::Finished) => break current,
                        Some(State::Failed { error }) => panic!("{error}"),
                        _ => tokio::time::sleep(Duration::from_millis(25)).await,
                    }
                }
            })
            .await
            .unwrap();
            jobs.begin_shutdown();
            assert_eq!(finished.transcription_files.len(), 3);
            assert_eq!(finished.automatic_transcription_checkpoints.len(), 3);
            assert_eq!(
                crate::output_inventory::available_transcription_checkpoints(&finished).len(),
                3
            );
            assert_eq!(fs::read(retained).unwrap(), retained_bytes);
            assert_eq!(
                retained.metadata().unwrap().modified().unwrap(),
                retained_stamp
            );
            assert_eq!(fs::read_dir(folder).unwrap().count(), 6);
        });
    }
}
