use super::{
    effective_recipe, equivalent_task, new_task, normalize_media_source, output_directories,
    validate_clip_bounds, validate_enqueue, web_url, EnqueueResult, Queue, SkippedDownload,
};
use crate::model::{DownloadOptions, MediaItem, Mode, Status};
use std::path::Path;

pub(super) fn same_source(original: &MediaItem, item: &MediaItem) -> bool {
    let Some(url) = web_url(&original.url) else {
        return false;
    };
    web_url(&item.url).as_ref() == Some(&url)
        && original.playlist_index == item.playlist_index
        && original
            .media_id
            .as_ref()
            .zip(item.media_id.as_ref())
            .is_none_or(|(original, refreshed)| original == refreshed)
}

impl Queue {
    pub(crate) fn enqueue_attachment_recovery(
        &self,
        source_id: &str,
        mut item: MediaItem,
        options: DownloadOptions,
    ) -> Result<EnqueueResult, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let snapshot = &runtime.snapshot;
        let source = snapshot
            .tasks
            .iter()
            .find(|task| task.id == source_id)
            .filter(|task| {
                task.status == Status::Done
                    && task.batch_merge.is_none()
                    && !task.missing_attachments.is_empty()
            })
            .ok_or("找不到可补下载的原任务。请重新打开成品详情。")?;
        if !same_source(&source.item, &item) {
            return Err("来源现在指向另一条作品。请从原链接重新解析后核对。".into());
        }
        normalize_media_source(&mut item)?;
        if item.media_id.is_none() {
            item.media_id.clone_from(&source.item.media_id);
        }
        let video = options.wants_video();
        if !video && options.mode != Mode::Pack {
            return Err("请在成品详情选择要补下载的附件。".into());
        }
        let destination = Path::new(&source.destination);
        if !destination.is_absolute() {
            return Err("原任务的保存位置已不可用。".into());
        }
        validate_enqueue(
            std::slice::from_ref(&item),
            &options,
            Some(destination),
            None,
        )?;
        snapshot
            .settings
            .connection
            .validate_download_speed(&options.transfer)?;
        validate_clip_bounds(&item, &options.clip_ranges())?;

        let recipe = effective_recipe(&options, &item)?;
        let candidates = snapshot
            .tasks
            .iter()
            .enumerate()
            .filter_map(|(index, task)| {
                let linked = task
                    .attachment_recovery_sources
                    .iter()
                    .any(|id| id == source_id);
                let can_reuse_manual = !video
                    && (item.playlist_index.is_none()
                        || (item.media_id.is_some() && task.item.media_id.is_some()));
                (task.id != source_id
                    && task.missing_attachments.is_empty()
                    && !task.skipped_fragments
                    && same_source(&item, &task.item)
                    && (linked || can_reuse_manual))
                    .then_some(index)
            })
            .collect::<Vec<_>>();
        if let Some(index) =
            equivalent_task(&snapshot.tasks, &candidates, &item, destination, &recipe)
        {
            let task = &snapshot.tasks[index];
            let existing_task_id = task.id.clone();
            if !task
                .attachment_recovery_sources
                .iter()
                .any(|id| id == source_id)
            {
                let mut next = snapshot.clone();
                next.tasks[index]
                    .attachment_recovery_sources
                    .push(source_id.to_owned());
                runtime.commit(next)?;
            }
            return Ok(EnqueueResult {
                skipped: vec![SkippedDownload {
                    item,
                    existing_task_id,
                }],
                ..EnqueueResult::default()
            });
        }

        let mut reserved = output_directories(&snapshot.tasks);
        let mut task = new_task(item, options, destination.to_path_buf(), &mut reserved)?;
        task.require_existing_destination = true;
        task.ignore_archive = video;
        task.attachment_recovery_sources.push(source_id.to_owned());
        let task_id = task.id.clone();
        let mut next = snapshot.clone();
        next.tasks.push(task);
        runtime.commit(next)?;
        drop(runtime);
        self.kick();
        Ok(EnqueueResult {
            added: 1,
            task_id: Some(task_id),
            ..EnqueueResult::default()
        })
    }
}
