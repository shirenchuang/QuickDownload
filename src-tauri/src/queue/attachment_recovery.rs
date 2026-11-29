use super::{
    effective_recipe, equivalent_task, new_task, normalize_media_source, output_directories,
    validate_clip_bounds, validate_enqueue, web_url, EnqueueResult, Queue, SkippedDownload,
};
use crate::{
    model::{
        subtitle_preference::{track_language, Mode as LanguageMode},
        DownloadOptions, MediaItem, MissingAttachment, MissingSubtitleTrack, Mode, Status,
        Subtitle, SubtitleSelection, Task,
    },
    output_inventory,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RecoveredAttachmentFile {
    pub(crate) task_id: String,
    pub(crate) file: output_inventory::OutputFile,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttachmentRecoveryStatus {
    pub(crate) complete: Vec<MissingAttachment>,
    pub(crate) recovered_subtitle_tracks: Vec<MissingSubtitleTrack>,
    pub(crate) remaining_subtitle_tracks: Vec<MissingSubtitleTrack>,
    pub(crate) files: Vec<RecoveredAttachmentFile>,
}

fn same_subtitle_timeline(left: &DownloadOptions, right: &DownloadOptions) -> bool {
    left.clip_ranges() == right.clip_ranges()
        && (!left.has_clips() || left.fast_clip == right.fast_clip)
        && left.remove_ranges == right.remove_ranges
        && left.hls_sections == right.hls_sections
        && !left.record_live
        && !right.record_live
        && left.live_limit_seconds.is_none()
        && right.live_limit_seconds.is_none()
        && !left.advanced.live_from_start
        && !right.advanced.live_from_start
        && left.advanced.wait_for_video.is_none()
        && right.advanced.wait_for_video.is_none()
        && left.advanced.split_chapters == right.advanced.split_chapters
        && left.advanced.chapter_filter() == right.advanced.chapter_filter()
        && left.advanced.remove_chapters == right.advanced.remove_chapters
        && left.advanced.sponsor_remove == right.advanced.sponsor_remove
}

fn recovered_subtitle_choices(
    source: &Task,
    tracks: &[Subtitle],
    status: &mut AttachmentRecoveryStatus,
) -> BTreeSet<usize> {
    let selection = source.options.subtitle_selection();
    let mut requested = source.missing_subtitle_tracks.clone();
    if requested.is_empty()
        && matches!(
            selection,
            SubtitleSelection::Tracks(_) | SubtitleSelection::Language(_)
        )
    {
        requested = selection.unavailable_tracks(&source.item.subtitles, &[]);
    }
    if requested.is_empty() && selection == SubtitleSelection::AllManual {
        requested = selection
            .for_item(&source.item.subtitles)
            .into_iter()
            .map(|track| MissingSubtitleTrack {
                id: track.id.clone(),
                automatic: Some(false),
                file_only: true,
            })
            .collect();
    }
    if requested.is_empty() {
        let selected = selection.for_item(tracks);
        let required = match &selection {
            SubtitleSelection::Priority(preference) if preference.mode == LanguageMode::Each => {
                preference.languages.len()
            }
            _ => 1,
        };
        if selected.len() >= required {
            status.complete.push(MissingAttachment::Subtitle);
            if selection == SubtitleSelection::Preferred {
                return (0..tracks.len()).collect();
            }
            return tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| {
                    selected
                        .iter()
                        .any(|selected| std::ptr::eq(*selected, *track))
                })
                .map(|(index, _)| index)
                .collect();
        }
        return BTreeSet::new();
    }
    let mut order = (0..requested.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| std::cmp::Reverse(requested[index].id.len()));
    let mut matched = vec![false; requested.len()];
    let mut used = BTreeSet::new();
    for index in order {
        let requested = &requested[index];
        if let Some((track_index, _)) = tracks.iter().enumerate().find(|(track_index, track)| {
            if used.contains(track_index)
                || requested
                    .automatic
                    .is_some_and(|origin| track.automatic != origin)
            {
                return false;
            }
            if let SubtitleSelection::Priority(preference) = &selection {
                if preference.manual_only && track.automatic {
                    return false;
                }
                if requested.automatic.is_none() {
                    return track_language(&track.id).is_some_and(|code| {
                        code == requested.id
                            || code
                                .strip_prefix(&requested.id)
                                .is_some_and(|suffix| suffix.starts_with('-'))
                    });
                }
            }
            track.id == requested.id
        }) {
            used.insert(track_index);
            matched[index] = true;
        }
    }
    for (track, matched) in requested.into_iter().zip(matched) {
        if matched {
            status.recovered_subtitle_tracks.push(track);
        } else {
            status.remaining_subtitle_tracks.push(track);
        }
    }
    if status.remaining_subtitle_tracks.is_empty() {
        status.complete.push(MissingAttachment::Subtitle);
    }
    used
}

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

pub(crate) fn recovery_tasks_by_source(tasks: &[Task]) -> HashMap<&str, Vec<&Task>> {
    let mut by_source = HashMap::<&str, Vec<&Task>>::new();
    for task in tasks.iter().filter(|task| task.status == Status::Done) {
        for source_id in &task.attachment_recovery_sources {
            by_source.entry(source_id).or_default().push(task);
        }
    }
    by_source
}

pub(crate) fn verified_attachment_recovery(
    source: &Task,
    recoveries: &[&Task],
) -> AttachmentRecoveryStatus {
    attachment_recovery_with_files(source, recoveries, |_, _| true)
}

pub(crate) fn attachment_recovery_with_files(
    source: &Task,
    recoveries: &[&Task],
    includes: impl Fn(&str, &str) -> bool,
) -> AttachmentRecoveryStatus {
    if source.missing_attachments.is_empty() {
        return AttachmentRecoveryStatus::default();
    }
    let mut recoveries = recoveries
        .iter()
        .copied()
        .filter(|recovery| same_source(&source.item, &recovery.item))
        .collect::<Vec<_>>();
    recoveries.reverse();
    recoveries.sort_by_key(|task| std::cmp::Reverse(task.completed_at));
    let mut status = AttachmentRecoveryStatus::default();
    let needs_subtitles = source
        .missing_attachments
        .contains(&MissingAttachment::Subtitle);
    let mut subtitles = BTreeMap::<(String, bool), (Subtitle, Vec<RecoveredAttachmentFile>)>::new();
    for recovery in recoveries {
        let Ok(inventory) = output_inventory::inventory(&recovery) else {
            continue;
        };
        for attachment in [MissingAttachment::Cover, MissingAttachment::Description] {
            if !source.missing_attachments.contains(&attachment)
                || status.complete.contains(&attachment)
            {
                continue;
            }
            let files = inventory
                .saved_attachment_files(&recovery, attachment)
                .filter(|file| includes(&recovery.id, &file.name))
                .map(|file| RecoveredAttachmentFile {
                    task_id: recovery.id.clone(),
                    file: file.clone(),
                })
                .collect::<Vec<_>>();
            if !files.is_empty() {
                status.complete.push(attachment);
                status.files.extend(files);
            }
        }
        if needs_subtitles
            && recovery.options.saves_subtitle_sidecars()
            && !recovery.skipped_fragments
            && source.recording_seconds.is_none()
            && recovery.recording_seconds.is_none()
            && source.options.subtitle_format == recovery.options.subtitle_format
            && same_subtitle_timeline(&source.options, &recovery.options)
        {
            for (track, file) in inventory.saved_source_subtitles(&recovery) {
                if !includes(&recovery.id, &file.name) {
                    continue;
                }
                let (_, files) = subtitles
                    .entry((track.id.clone(), track.automatic))
                    .or_insert_with(|| (track.clone(), Vec::new()));
                if files.first().is_none_or(|file| file.task_id == recovery.id) {
                    files.push(RecoveredAttachmentFile {
                        task_id: recovery.id.clone(),
                        file: file.clone(),
                    });
                }
            }
        }
    }
    if needs_subtitles {
        let (tracks, files): (Vec<_>, Vec<_>) = subtitles.into_values().unzip();
        let matched = recovered_subtitle_choices(source, &tracks, &mut status);
        status.files.extend(
            files
                .into_iter()
                .enumerate()
                .filter(|(index, _)| matched.contains(index))
                .flat_map(|(_, files)| files),
        );
    }
    status
}

impl Queue {
    pub(crate) fn attachment_recovery_status(
        &self,
        source_id: &str,
    ) -> Result<AttachmentRecoveryStatus, String> {
        let (source, recoveries) = {
            let runtime = self.state.lock().expect("queue lock");
            let tasks = &runtime.snapshot.tasks;
            let source = tasks
                .iter()
                .find(|task| task.id == source_id && task.status == Status::Done)
                .ok_or("找不到这个已完成的任务")?;
            let recoveries = tasks
                .iter()
                .filter(|task| {
                    task.status == Status::Done
                        && same_source(&source.item, &task.item)
                        && task
                            .attachment_recovery_sources
                            .iter()
                            .any(|id| id == source_id)
                })
                .cloned()
                .collect::<Vec<_>>();
            (source.clone(), recoveries)
        };
        Ok(verified_attachment_recovery(
            &source,
            &recoveries.iter().collect::<Vec<_>>(),
        ))
    }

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
