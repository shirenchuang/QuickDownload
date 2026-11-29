use super::*;
use crate::{batch_result, smoke::options, task_file::TaskRecipe};

fn open_queue(root: &Path) -> Queue {
    Queue::open(
        &root.join("queue.sqlite3"),
        Settings {
            destination: root.join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        },
        Tools::discover(root, root.join("cache")),
    )
    .unwrap()
}

#[test]
fn batch_results_track_ordinary_submissions_after_restart_and_export_scoped_rows() {
    let root = tempfile::tempdir().unwrap();
    let queue = open_queue(root.path());
    queue.set_paused(true).unwrap();
    let first = tests::media(1);
    let mut second = tests::media(2);
    second.title = "=采访，第二段".into();
    second.url = "https://www.youtube.com/watch?v=5eON_8rgKzk&token=private-token".into();
    let mut third = tests::media(3);
    third.url = "https://example.test/video?access=private-token".into();
    queue
        .enqueue(vec![first.clone()], options(Mode::Video))
        .unwrap();
    let result = queue
        .enqueue(
            vec![first, second, third, tests::media(4)],
            options(Mode::Video),
        )
        .unwrap();
    assert_eq!(result.added, 3);
    assert_eq!(result.skipped.len(), 1);
    let (batch_id, waiting_id) = {
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        let batch_id = next.tasks[1].batch_id.clone().unwrap();
        assert!(next.tasks[0].batch_id.is_none());
        assert!(next.tasks[1..]
            .iter()
            .all(|task| task.batch_id.as_ref() == Some(&batch_id)));
        assert_eq!(next.download_batches[&batch_id].slots(), u32::MAX);
        let file = root.path().join("音视频成品.mp4");
        fs::write(&file, b"ready").unwrap();
        next.tasks[1].status = Status::Done;
        next.tasks[1].output_path = Some(file.to_string_lossy().into_owned());
        next.tasks[1].completed_at = Some(1_710_000_000);
        next.tasks[2].status = Status::Failed;
        next.tasks[2].error =
            Some("HTTP Error 503 https://example.test/?access=private-token".into());
        next.tasks[3].scheduled_at = Some(now_seconds() + 600);
        let id = next.tasks[3].id.clone();
        runtime.commit(next).unwrap();
        (batch_id, id)
    };
    drop(queue);
    let queue = open_queue(root.path());
    let snapshot = queue.snapshot();
    let submission = snapshot.download_batches[&batch_id]
        .submission
        .as_ref()
        .unwrap();
    assert_eq!(
        (submission.queued, submission.skipped, submission.reused),
        (3, 1, 0)
    );
    let path = root.path().join("结果.csv");
    assert_eq!(
        batch_result::export(&snapshot, &batch_id, None, &path).unwrap(),
        3
    );
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with('\u{feff}'));
    assert!(text.contains("\"'=采访，第二段\""));
    assert!(text.contains("https://www.youtube.com/watch?v=5eON_8rgKzk"));
    assert!(text.contains("音视频成品.mp4"));
    assert!(text.contains("完成") && text.contains("失败") && text.contains("已预约"));
    assert!(text.contains("HTTP 503") && !text.contains("private-token"));
    assert!(!text.contains("Episode 1"));
    let failure_id = snapshot.tasks[2].id.clone();
    let selected = root.path().join("筛选结果.csv");
    let ids = vec![waiting_id.clone(), failure_id.clone()];
    assert_eq!(
        batch_result::export(&snapshot, &batch_id, Some(&ids), &selected).unwrap(),
        2
    );
    let filtered = fs::read_to_string(&selected).unwrap();
    assert_eq!(filtered.lines().count(), 3);
    assert!(filtered.contains("HTTP 503") && filtered.contains("已预约"));
    assert!(!filtered.contains("音视频成品.mp4") && !filtered.contains("private-token"));
    assert!(filtered.find("HTTP 503").unwrap() < filtered.find("已预约").unwrap());
    let outside_ids = [failure_id, snapshot.tasks[0].id.clone()];
    assert!(batch_result::export(&snapshot, &batch_id, Some(&outside_ids), &selected).is_err());
    assert!(batch_result::export(&snapshot, &batch_id, Some(&[]), &selected).is_err());
    assert_eq!(fs::read_to_string(&selected).unwrap(), filtered);
    queue.action(&waiting_id, "remove").unwrap();
    let snapshot = queue.snapshot();
    assert_eq!(
        snapshot.download_batches[&batch_id]
            .submission
            .as_ref()
            .unwrap()
            .queued,
        3
    );
    assert_eq!(
        batch_result::export(&snapshot, &batch_id, None, &path).unwrap(),
        2
    );
    assert!(!fs::read_to_string(path).unwrap().contains("已预约"));
    assert!(batch_result::export(&snapshot, &batch_id, Some(&ids), &selected).is_err());
    assert_eq!(fs::read_to_string(selected).unwrap(), filtered);
}

#[test]
fn batch_results_group_recipes_imported_together() {
    let root = tempfile::tempdir().unwrap();
    let queue = open_queue(root.path());
    queue.set_paused(true).unwrap();
    let mut reservations = Reservations::default();
    let recipes: Vec<_> = [1, 2]
        .into_iter()
        .map(|position| {
            let task = new_task(
                tests::media(position),
                options(Mode::Video),
                root.path().into(),
                &mut reservations,
            )
            .unwrap();
            TaskRecipe::from(&task)
        })
        .collect();
    queue.add_task_file(recipes).unwrap();
    let snapshot = queue.snapshot();
    let id = snapshot.tasks[0].batch_id.as_deref().unwrap();
    assert_eq!(snapshot.tasks[1].batch_id.as_deref(), Some(id));
    assert_eq!(
        snapshot.download_batches[id]
            .submission
            .as_ref()
            .unwrap()
            .queued,
        2
    );
    assert_eq!(snapshot.download_batches[id].slots(), u32::MAX);
}
