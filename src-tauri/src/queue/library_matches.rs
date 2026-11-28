use super::{archive, archive_db_error, completed_output_available, Queue, Status, Task};
use crate::model::Mode;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_ITEMS: usize = 1000;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MediaKind {
    Video,
    Audio,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Source {
    pub(crate) key: String,
    pub(crate) media_id: Option<String>,
    #[serde(default)]
    pub(crate) archive_keys: Vec<String>,
    #[serde(default)]
    pub(crate) live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Match {
    Saved,
    Queued,
    Archived,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    key: String,
    status: Match,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
}

fn has_complete_media(task: &Task, kind: MediaKind) -> bool {
    let options = &task.options;
    let relevant_media = match kind {
        MediaKind::Video => options.wants_video() && !task.item.is_audio_only(),
        MediaKind::Audio => options.mode == Mode::Audio,
    };
    relevant_media
        && archive::eligible(task)
        && options.live_limit_seconds.is_none()
        && !options.advanced.live_from_start
        && !options.advanced.split_chapters
        && options.advanced.sponsor_remove.is_empty()
        && options
            .advanced
            .remove_chapters
            .as_deref()
            .is_none_or(|value| value.trim().is_empty())
}

impl Queue {
    pub(crate) fn library_matches(
        &self,
        items: Vec<Source>,
        kind: MediaKind,
    ) -> Result<Vec<Row>, String> {
        if !(1..=MAX_ITEMS).contains(&items.len()) {
            return Err(format!("每次可核对 1 到 {MAX_ITEMS} 项下载记录。"));
        }
        let keys: HashSet<_> = items
            .iter()
            .filter(|item| !item.live)
            .map(|item| item.key.as_str())
            .collect();
        let (mut candidates, archived) = {
            let mut candidates = HashMap::<String, Vec<Task>>::new();
            let runtime = self.state.lock().expect("queue lock");
            for task in &runtime.snapshot.tasks {
                if !matches!(task.status, Status::Done | Status::Waiting | Status::Paused)
                    && !task.status.running()
                {
                    continue;
                }
                let identity = task.item.identity();
                if keys.contains(identity.as_str()) && has_complete_media(task, kind) {
                    candidates.entry(identity).or_default().push(task.clone());
                }
            }
            let archived = items
                .iter()
                .map(|item| {
                    if item.live {
                        return Ok(false);
                    }
                    archive::contains_keys(&runtime.db, &item.archive_keys)
                        .map_err(archive_db_error)
                })
                .collect::<Result<Vec<_>, String>>()?;
            (candidates, archived)
        };
        for tasks in candidates.values_mut() {
            tasks.sort_by_key(|task| match task.status {
                Status::Done => (0, Reverse(task.completed_at)),
                status if status.running() => (1, Reverse(None)),
                Status::Waiting => (2, Reverse(None)),
                _ => (3, Reverse(None)),
            });
        }
        let mut rows = Vec::new();
        for (item, archived) in items.into_iter().zip(archived) {
            if item.live {
                continue;
            }
            let mut matching = candidates.get(&item.key).into_iter().flatten().filter(|task| {
                if task.item.playlist_index.is_some() {
                    return item.media_id.as_ref().is_some_and(|id| task.item.media_id.as_ref() == Some(id));
                }
                !matches!((&item.media_id, &task.item.media_id), (Some(current), Some(saved)) if current != saved)
            });
            if let Some(task) = matching
                .find(|task| task.status != Status::Done || completed_output_available(task))
            {
                rows.push(Row {
                    key: item.key,
                    status: if task.status == Status::Done {
                        Match::Saved
                    } else {
                        Match::Queued
                    },
                    task_id: Some(task.id.clone()),
                });
            } else if archived {
                rows.push(Row {
                    key: item.key,
                    status: Match::Archived,
                    task_id: None,
                });
            }
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::MediaItem, smoke::options};
    use std::fs;

    #[test]
    fn matches_only_available_complete_media_and_keeps_archive_distinct() {
        let root = tempfile::tempdir().unwrap();
        let queue = super::super::tests::paused_queue(root.path());
        let mut items: Vec<_> = (1..=9).map(super::super::tests::media).collect();
        items[5].archive_keys = vec!["generic known".into()];
        items[6].archive_keys = vec!["generic known".into()];
        items[6].live_status = Some("is_live".into());
        items[8].playlist_index = Some(3);
        items[8].media_id = Some("old work".into());
        let archive = root.path().join("existing.txt");
        fs::write(&archive, b"generic known\n").unwrap();
        queue.import_archive(&archive).unwrap();
        for (index, item) in items.iter().enumerate() {
            let mode = if index == 2 { Mode::Audio } else { Mode::Video };
            queue.enqueue(vec![item.clone()], options(mode)).unwrap();
        }
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for index in [0, 2, 3, 4, 8] {
                let task = &mut next.tasks[index];
                task.status = Status::Done;
                let extension = if index == 2 { "mp3" } else { "mp4" };
                let path = root.path().join(format!("file-{index}.{extension}"));
                if index != 4 {
                    fs::write(&path, b"completed output").unwrap();
                }
                task.output_path = Some(path.to_string_lossy().into_owned());
            }
            next.tasks[3].options.start = Some(1.0);
            next.tasks[3].options.end = Some(2.0);
            for index in [5, 6, 7] {
                next.tasks[index].status = Status::Failed;
            }
            runtime.commit(next).unwrap();
        }
        items[8].media_id = Some("different work after reorder".into());
        let lookup = |media: &[MediaItem], kind| {
            queue
                .library_matches(
                    media
                        .iter()
                        .map(|item| Source {
                            key: item.identity(),
                            media_id: item.media_id.clone(),
                            archive_keys: item.archive_keys.clone(),
                            live: crate::live_recording::is_live_candidate(item),
                        })
                        .collect(),
                    kind,
                )
                .unwrap()
                .into_iter()
                .map(|row| (row.key, row.status, row.task_id))
                .collect::<Vec<_>>()
        };
        let snapshot = queue.snapshot();
        let task_id = |index: usize| Some(snapshot.tasks[index].id.clone());
        let before = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(
            lookup(&items, MediaKind::Video),
            [
                (items[0].identity(), Match::Saved, task_id(0)),
                (items[1].identity(), Match::Queued, task_id(1)),
                (items[5].identity(), Match::Archived, None),
            ]
        );
        assert_eq!(
            lookup(&items[..3], MediaKind::Audio),
            [(items[2].identity(), Match::Saved, task_id(2))]
        );
        assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), before);

        items[8].media_id = Some("old work".into());
        assert_eq!(
            lookup(&items[8..], MediaKind::Video),
            [(items[8].identity(), Match::Saved, task_id(8))]
        );
        fs::remove_file(root.path().join("file-0.mp4")).unwrap();
        assert!(lookup(&items[..1], MediaKind::Video).is_empty());
        assert!(!queue.archive_info().unwrap().skipping);
    }

    #[test]
    fn opens_newest_available_output_then_prefers_an_active_download() {
        let root = tempfile::tempdir().unwrap();
        let queue = super::super::tests::paused_queue(root.path());
        let item = super::super::tests::media(1);
        for _ in 0..4 {
            queue
                .enqueue_again(vec![item.clone()], options(Mode::Video))
                .unwrap();
        }
        let old = root.path().join("older.mp4");
        let recent = root.path().join("recent.mp4");
        fs::write(&old, b"older media").unwrap();
        fs::write(&recent, b"recent media").unwrap();
        {
            let mut runtime = queue.state.lock().unwrap();
            let mut next = runtime.snapshot.clone();
            for (index, path) in [&old, &recent].into_iter().enumerate() {
                let task = &mut next.tasks[index];
                task.status = Status::Done;
                task.completed_at = Some((index + 1) as u64);
                task.output_path = Some(path.to_string_lossy().into_owned());
            }
            next.tasks[3].status = Status::Downloading;
            runtime.commit(next).unwrap();
        }
        let tasks = queue.snapshot().tasks;
        let assert_match = |index: usize, status| {
            let rows = queue
                .library_matches(
                    vec![Source {
                        key: item.identity(),
                        media_id: item.media_id.clone(),
                        archive_keys: vec![],
                        live: false,
                    }],
                    MediaKind::Video,
                )
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].status, status);
            assert_eq!(rows[0].task_id.as_deref(), Some(tasks[index].id.as_str()));
        };
        assert_match(1, Match::Saved);
        fs::remove_file(recent).unwrap();
        assert_match(0, Match::Saved);
        fs::remove_file(old).unwrap();
        assert_match(3, Match::Queued);
    }
}
