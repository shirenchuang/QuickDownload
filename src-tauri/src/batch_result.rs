use crate::{
    diagnostics::DiagnosticTrace,
    history_delivery::{
        AttachmentDeliveryNotes, RECOVERED_ATTACHMENT_COLUMN, UNRESOLVED_ATTACHMENT_COLUMN,
    },
    history_export::{
        attachment_warning, csv_row, fragment_warning, FRAGMENT_WARNING_COLUMN,
        MISSING_ATTACHMENT_COLUMN,
    },
    model::{Snapshot, Status, Task},
    output_inventory, portable_file, site_limits,
    subscriptions::now_seconds,
};

fn saved_attachment_warning(task: &Task) -> String {
    if task.status == Status::Done {
        attachment_warning(&task.missing_attachments, &task.missing_subtitle_tracks)
    } else {
        String::new()
    }
}
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

fn scoped_tasks<'a>(
    snapshot: &'a Snapshot,
    id: &str,
    task_ids: Option<&[String]>,
) -> Result<Vec<(usize, &'a Task)>, String> {
    let selection = task_ids.map(|ids| ids.iter().map(String::as_str).collect::<HashSet<_>>());
    let tasks: Vec<_> = snapshot
        .tasks
        .iter()
        .filter(|task| task.batch_id.as_deref() == Some(id))
        .enumerate()
        .filter(|(_, task)| {
            selection
                .as_ref()
                .is_none_or(|ids| ids.contains(task.id.as_str()))
        })
        .collect();
    if selection
        .as_ref()
        .is_some_and(|ids| ids.len() != tasks.len())
    {
        return Err("所选任务已变化，请重新核对批次明细。".into());
    }
    Ok(tasks)
}

pub(crate) fn delivery_manifest(
    snapshot: &Snapshot,
    id: &str,
    task_ids: Option<&[String]>,
    packed: &HashMap<&str, usize>,
    attachment_notes: &HashMap<String, AttachmentDeliveryNotes>,
    include_links: bool,
) -> Result<Vec<u8>, String> {
    let batch = snapshot
        .download_batches
        .get(id)
        .ok_or("此批次已移除，请刷新批次结果。")?;
    let tasks = scoped_tasks(snapshot, id, task_ids)?;
    if tasks
        .iter()
        .filter(|(_, task)| task.status == Status::Done && packed.contains_key(task.id.as_str()))
        .count()
        != packed.len()
    {
        return Err("所选成品已变化。请重新核对此批成品。".into());
    }
    let mut output = b"\xef\xbb\xbf".to_vec();
    let mut columns = vec!["批次", "本批顺序", "标题", "状态", "来源", "包内文件数"];
    if include_links {
        columns.push("可分享来源链接");
    }
    columns.extend([
        FRAGMENT_WARNING_COLUMN,
        MISSING_ATTACHMENT_COLUMN,
        RECOVERED_ATTACHMENT_COLUMN,
        UNRESOLVED_ATTACHMENT_COLUMN,
    ]);
    let write_error = |error| format!("无法生成批次清单。{error}");
    csv_row(&mut output, &columns).map_err(write_error)?;
    let now = now_seconds();
    for (index, task) in tasks {
        let sequence = (index + 1).to_string();
        let count = packed
            .get(task.id.as_str())
            .copied()
            .unwrap_or_default()
            .to_string();
        let mut row = vec![
            batch.title.as_str(),
            &sequence,
            task.item.title.as_str(),
            status_label(task, snapshot, now),
            task.item.source.as_str(),
            &count,
        ];
        let link = include_links
            .then(|| output_inventory::source_page(&task.item.url).and_then(|(_, link)| link))
            .flatten();
        if include_links {
            row.push(link.as_deref().unwrap_or_default());
        }
        row.push(fragment_warning(task.skipped_fragments));
        let missing = saved_attachment_warning(task);
        row.push(&missing);
        let attachments = attachment_notes.get(&task.id);
        row.push(
            attachments
                .map(|notes| notes.recovered.as_str())
                .unwrap_or_default(),
        );
        row.push(
            attachments
                .map(|notes| notes.unresolved.as_str())
                .unwrap_or_default(),
        );
        csv_row(&mut output, &row).map_err(write_error)?;
    }
    Ok(output)
}

pub(crate) fn export(
    snapshot: &Snapshot,
    id: &str,
    task_ids: Option<&[String]>,
    path: &Path,
) -> Result<usize, String> {
    let batch = snapshot
        .download_batches
        .get(id)
        .ok_or("此批次已移除，请刷新批次结果。")?;
    let tasks = scoped_tasks(snapshot, id, task_ids)?;
    if tasks.is_empty() {
        return Err("此批次没有可导出的任务。".into());
    }
    let mut output = vec![0xef, 0xbb, 0xbf];
    csv_row(
        &mut output,
        &[
            "批次",
            "标题",
            "状态",
            "来源",
            "可分享来源链接",
            "记录的成品路径",
            "完成时间（UTC）",
            "说明",
            FRAGMENT_WARNING_COLUMN,
            MISSING_ATTACHMENT_COLUMN,
        ],
    )
    .map_err(|error| format!("无法生成批次结果。{error}"))?;
    let count = tasks.len();
    let now = now_seconds();
    for (_, task) in tasks {
        let link = output_inventory::source_page(&task.item.url).and_then(|(_, link)| link);
        let completed_at = task
            .completed_at
            .and_then(|value| i64::try_from(value).ok())
            .and_then(|value| chrono::DateTime::from_timestamp(value, 0))
            .map(|value| value.to_rfc3339_opts(chrono::SecondsFormat::Secs, true));
        let description = match task.status {
            Status::Failed => task
                .diagnostics
                .as_ref()
                .map(DiagnosticTrace::summary)
                .or_else(|| {
                    task.error
                        .as_deref()
                        .map(|error| DiagnosticTrace::legacy(error).summary())
                })
                .unwrap_or_default(),
            Status::Filtered => task.error.clone().unwrap_or_default(),
            _ => String::new(),
        };
        csv_row(
            &mut output,
            &[
                &batch.title,
                &task.item.title,
                status_label(task, snapshot, now),
                &task.item.source,
                link.as_deref().unwrap_or_default(),
                task.output_path.as_deref().unwrap_or_default(),
                completed_at.as_deref().unwrap_or_default(),
                &description,
                fragment_warning(task.skipped_fragments),
                &saved_attachment_warning(task),
            ],
        )
        .map_err(|error| format!("无法生成批次结果。{error}"))?;
    }
    portable_file::write_csv(path, &output, "批次结果")?;
    Ok(count)
}

fn status_label(task: &Task, snapshot: &Snapshot, now: u64) -> &'static str {
    match task.status {
        Status::Waiting if task.waiting_for_destination => "等待保存位置",
        Status::Waiting
            if site_limits::deadline(&snapshot.site_limits, task).is_some_and(|at| at > now) =>
        {
            "站点限流"
        }
        Status::Waiting if task.network_retry.is_some_and(|retry| retry.at > now) => "等待网络重试",
        Status::Waiting if task.scheduled_at.is_some_and(|at| at > now) => "已预约",
        Status::Waiting => "待下载",
        Status::Downloading if task.recording_seconds.is_some() => "录制中",
        Status::Downloading => "下载中",
        Status::Processing => "处理中",
        Status::Paused => "已暂停",
        Status::Failed => "失败",
        Status::Archived => "归档跳过",
        Status::Filtered => "筛选跳过",
        Status::Limited => "待确认大小",
        Status::Done => "完成",
    }
}
