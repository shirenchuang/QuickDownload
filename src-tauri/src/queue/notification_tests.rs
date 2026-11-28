use super::{
    tests::{media, paused_queue},
    *,
};
use crate::automatic_transcription::State;

#[test]
fn notifications_report_committed_outcomes_once_and_ignore_nonterminal_changes() {
    let directory = tempfile::tempdir().unwrap();
    let queue = paused_queue(directory.path());
    assert!(!queue.snapshot().task_notifications);
    queue
        .enqueue((1..=10).map(media).collect(), DownloadOptions::default())
        .unwrap();
    queue.set_task_notifications(true).unwrap();
    {
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        for task in &mut next.tasks[..6] {
            task.status = Status::Downloading;
        }
        next.tasks[6].status = Status::Done;
        next.tasks[6].automatic_transcription = Some(State::Running);
        next.tasks[7].status = Status::Done;
        next.tasks[7].automatic_transcription = Some(State::Running);
        next.tasks[8].status = Status::Done;
        next.tasks[8].automatic_transcription = Some(State::Running);
        next.tasks[9].publish_pending = true;
        runtime.commit(next).unwrap();
    }
    assert!(queue.take_task_notifications().is_empty());
    {
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        for (task, status) in next.tasks.iter_mut().zip([
            Status::Done,
            Status::Failed,
            Status::Limited,
            Status::Archived,
            Status::Waiting,
            Status::Paused,
        ]) {
            task.status = status;
        }
        next.tasks[6].automatic_transcription = Some(State::Finished);
        next.tasks[7].automatic_transcription = Some(State::Failed {
            error: "fixture".into(),
        });
        next.tasks[8].automatic_transcription = Some(State::Cancelled);
        next.tasks[9].status = Status::Done;
        next.tasks[9].publish_pending = false;
        let failed = runtime.commit_with(next.clone(), |_| Err(rusqlite::Error::InvalidQuery));
        assert!(failed.is_err());
        assert!(runtime.task_notifications.is_empty());
        runtime.commit(next.clone()).unwrap();
        runtime.commit(next).unwrap();
    }
    queue.report_task_outcome(Work::Translation, true);
    let mut expected = NotificationSummary::default();
    for (work, done) in [
        (Work::Download, true),
        (Work::Download, true),
        (Work::Download, false),
        (Work::Download, false),
        (Work::Transcription, true),
        (Work::Transcription, false),
        (Work::Translation, true),
    ] {
        expected.record(work, done);
    }
    assert_eq!(queue.take_task_notifications(), expected);
    assert!(queue.take_task_notifications().is_empty());
    drop(queue);

    let reopened = paused_queue(directory.path());
    assert!(reopened.snapshot().task_notifications);
    assert!(reopened.take_task_notifications().is_empty());
    reopened.report_task_outcome(Work::Translation, false);
    reopened.set_task_notifications(false).unwrap();
    reopened.report_task_outcome(Work::Translation, false);
    assert!(reopened.take_task_notifications().is_empty());
}
