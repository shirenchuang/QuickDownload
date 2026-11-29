use crate::{
    batch_result,
    engine::{safe_component, safe_component_limited, INPUT_LIMIT},
    history_export::{
        attachment_warning, csv_row, fragment_warning, FRAGMENT_WARNING_COLUMN,
        MISSING_ATTACHMENT_COLUMN,
    },
    model::{MissingAttachment, MissingSubtitleTrack, Snapshot, Status, Task, MAX_SAFE_JSON_INTEGER},
    output_folders::storage::{inspect_destination, Storage},
    output_inventory::{self, OutputFile},
    queue::{
        attachment_recovery_with_files, recovery_tasks_by_source, verified_attachment_recovery,
        AttachmentRecoveryStatus, Queue,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use zip::{result::ZipError, write::SimpleFileOptions, CompressionMethod, ZipWriter};

const MAX_FILES: usize = 5000;
const BATCH_TASK_LIMIT: usize = 1000;
const MANIFEST: &str = "成品清单.csv";
const BATCH_MANIFEST: &str = "批次清单.csv";
pub(crate) const CHECKSUMS: &str = "SHA256SUMS.txt";
const CHECKSUM_COLUMN: &str = "SHA-256";
const PATH_COLUMN: &str = "压缩包内路径";
pub(crate) const RECOVERED_ATTACHMENT_COLUMN: &str = "随包补齐";
pub(crate) const UNRESOLVED_ATTACHMENT_COLUMN: &str = "原缺项仍未交付";

pub(crate) struct AttachmentDeliveryNotes {
    pub(crate) recovered: String,
    pub(crate) unresolved: String,
}

impl AttachmentDeliveryNotes {
    fn from_recovery(task: &Task, recovery: &AttachmentRecoveryStatus) -> Self {
        let recovered = task
            .missing_attachments
            .iter()
            .copied()
            .filter(|kind| {
                recovery.complete.contains(kind)
                    || (*kind == MissingAttachment::Subtitle
                        && !recovery.recovered_subtitle_tracks.is_empty())
            })
            .collect::<Vec<_>>();
        let unresolved = task
            .missing_attachments
            .iter()
            .copied()
            .filter(|kind| !recovery.complete.contains(kind))
            .map(|kind| {
                let tracks = if kind == MissingAttachment::Subtitle
                    && !recovery.remaining_subtitle_tracks.is_empty()
                {
                    &recovery.remaining_subtitle_tracks
                } else {
                    &task.missing_subtitle_tracks
                };
                attachment_warning(&[kind], tracks)
            })
            .collect::<Vec<_>>()
            .join("、");
        Self {
            recovered: attachment_warning(&recovered, &recovery.recovered_subtitle_tracks),
            unresolved,
        }
    }
}

mod verification;
pub(crate) use verification::{verify, Verification};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreviewGroup {
    task_id: String,
    title: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    skipped_fragments: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_attachments: Vec<MissingAttachment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_subtitle_tracks: Vec<MissingSubtitleTrack>,
    files: Vec<PreviewFile>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewFile {
    #[serde(flatten)]
    file: OutputFile,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery_task_id: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    groups: Vec<PreviewGroup>,
    warnings: Vec<PreviewWarning>,
}

#[derive(Serialize)]
struct PreviewWarning {
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    relink: Option<RelinkTarget>,
}

#[derive(Serialize)]
struct RelinkTarget {
    id: String,
    title: String,
}

impl Preview {
    fn warn(&mut self, message: String, task: Option<&Task>) {
        let relink = task
            .filter(|task| task.output_path.is_some() && output_inventory::needs_relink(task))
            .map(|task| RelinkTarget {
                id: task.id.clone(),
                title: task.item.title.clone(),
            });
        self.warnings.push(PreviewWarning { message, relink });
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Selection {
    task_id: String,
    recovery_task_id: Option<String>,
    name: String,
    bytes: u64,
    modified_at: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Progress {
    current: String,
    completed_files: usize,
    total_files: usize,
    copied_bytes: u64,
    total_bytes: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    name: String,
    files: usize,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovered_tasks: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tasks_with_unresolved_attachments: Option<usize>,
}

pub(crate) struct BatchScope<'a> {
    pub id: &'a str,
    pub task_ids: Option<&'a [String]>,
}

fn task_limit(batch_id: Option<&str>) -> usize {
    if batch_id.is_some() {
        BATCH_TASK_LIMIT
    } else {
        INPUT_LIMIT
    }
}

pub(crate) fn preview(
    queue: &Queue,
    ids: Vec<String>,
    batch_id: Option<&str>,
) -> Result<Preview, String> {
    let limit = task_limit(batch_id);
    if !(1..=limit).contains(&ids.len()) {
        return Err(format!("请选择 1 到 {limit} 项下载历史。"));
    }
    let snapshot = queue.snapshot();
    if batch_id.is_some_and(|id| !snapshot.download_batches.contains_key(id)) {
        return Err("此批次已移除，请刷新批次结果。".into());
    }
    let tasks: HashMap<_, _> = snapshot
        .tasks
        .iter()
        .filter(|task| {
            task.status == Status::Done
                && batch_id.is_none_or(|id| task.batch_id.as_deref() == Some(id))
        })
        .map(|task| (task.id.as_str(), task))
        .collect();
    let recoveries = recovery_tasks_by_source(&snapshot.tasks);
    let mut result = Preview {
        groups: Vec::new(),
        warnings: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut included = HashSet::new();
    let mut claimed_recoveries = HashSet::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(&task) = tasks.get(id.as_str()) else {
            result.warn("有一项下载历史已无法访问。".into(), None);
            continue;
        };
        let title = &task.item.title;
        let mut files = match output_inventory::inventory(task) {
            Ok(inventory) if !inventory.files.is_empty() => {
                if inventory.missing_primary {
                    result.warn(format!("「{title}」的部分主成品已无法访问。"), Some(task));
                }
                inventory
                    .files
                    .into_iter()
                    .map(|file| PreviewFile {
                        file,
                        recovery_task_id: None,
                    })
                    .collect::<Vec<_>>()
            }
            Ok(_) => {
                result.warn(format!("「{title}」没有可用的主成品。"), Some(task));
                Vec::new()
            }
            Err(error) => {
                result.warn(format!("「{title}」{error}"), Some(task));
                Vec::new()
            }
        };
        if let Some(related) = recoveries.get(id.as_str()) {
            let recovery = verified_attachment_recovery(task, related);
            files.extend(recovery.files.into_iter().filter_map(|entry| {
                claimed_recoveries
                    .insert((entry.task_id.clone(), entry.file.name.clone()))
                    .then_some(PreviewFile {
                        recovery_task_id: Some(entry.task_id),
                        file: entry.file,
                    })
            }));
        }
        for entry in &files {
            included.insert((
                entry.recovery_task_id.as_deref().unwrap_or(&id).to_owned(),
                entry.file.name.clone(),
            ));
            if included.len() > MAX_FILES {
                return Err(format!(
                    "本次最多核对 {MAX_FILES} 个文件，请减少任务后重试。"
                ));
            }
        }
        if !files.is_empty() {
            result.groups.push(PreviewGroup {
                task_id: id,
                title: title.clone(),
                skipped_fragments: task.skipped_fragments,
                missing_attachments: task.missing_attachments.clone(),
                missing_subtitle_tracks: task.missing_subtitle_tracks.clone(),
                files,
            });
        }
    }
    for group in &mut result.groups {
        group.files.retain(|entry| {
            entry.recovery_task_id.is_some()
                || !claimed_recoveries.contains(&(group.task_id.clone(), entry.file.name.clone()))
        });
    }
    result.groups.retain(|group| !group.files.is_empty());
    Ok(result)
}

pub(crate) fn validate(files: &[Selection], batch_id: Option<&str>) -> Result<u64, String> {
    if !(1..=MAX_FILES).contains(&files.len()) {
        return Err(format!("请选择 1 到 {MAX_FILES} 个成品文件。"));
    }
    let mut tasks = HashSet::new();
    let mut selected = HashSet::new();
    let mut bytes = 0u64;
    for file in files {
        tasks.insert(file.task_id.as_str());
        let owner = file.recovery_task_id.as_deref().unwrap_or(&file.task_id);
        if !selected.insert((owner, file.name.as_str())) {
            return Err("请勿重复选择同一个成品文件。".into());
        }
        bytes = bytes
            .checked_add(file.bytes)
            .filter(|size| *size <= MAX_SAFE_JSON_INTEGER)
            .ok_or("选中文件的体积超过单次导出范围。")?;
    }
    let limit = task_limit(batch_id);
    if tasks.len() > limit {
        return Err(format!("每次最多导出 {limit} 项下载历史。"));
    }
    Ok(bytes)
}

fn prepare_attachment_notes(
    snapshot: &Snapshot,
    files: &[Selection],
) -> Result<HashMap<String, AttachmentDeliveryNotes>, String> {
    let mut selected_by_source = HashMap::<&str, HashSet<(&str, &str)>>::new();
    for file in files {
        let selected = selected_by_source.entry(&file.task_id).or_default();
        if let Some(owner) = &file.recovery_task_id {
            selected.insert((owner, &file.name));
        }
    }
    let tasks: HashMap<_, _> = snapshot
        .tasks
        .iter()
        .filter(|task| task.status == Status::Done)
        .map(|task| (task.id.as_str(), task))
        .collect();
    let recoveries = recovery_tasks_by_source(&snapshot.tasks);
    let mut notes = HashMap::new();
    for (id, selected) in selected_by_source {
        let source = tasks
            .get(id)
            .ok_or("所选成品已无法访问，请重新核对成品。")?;
        if selected.is_empty() && source.missing_attachments.is_empty() {
            continue;
        }
        let state = if selected.is_empty() {
            AttachmentRecoveryStatus::default()
        } else {
            let related = recoveries.get(id).map(Vec::as_slice).unwrap_or_default();
            let available = verified_attachment_recovery(source, related);
            let keys = available
                .files
                .iter()
                .map(|entry| (entry.task_id.as_str(), entry.file.name.as_str()))
                .collect::<HashSet<_>>();
            if let Some((_, name)) = selected.difference(&keys).next() {
                return Err(format!("「{name}」的补下载文件已变化，请重新核对成品。"));
            }
            if selected.len() == keys.len() {
                available
            } else {
                attachment_recovery_with_files(source, related, |owner, name| {
                    selected.contains(&(owner, name))
                })
            }
        };
        notes.insert(
            id.to_owned(),
            AttachmentDeliveryNotes::from_recovery(source, &state),
        );
    }
    Ok(notes)
}

pub(crate) fn export(
    queue: &Queue,
    files: Vec<Selection>,
    destination: &Path,
    include_links: bool,
    batch: Option<BatchScope<'_>>,
    cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    let total_bytes = validate(&files, batch.as_ref().map(|scope| scope.id))?;
    if *cancel.borrow() {
        return Err("已取消成品导出。".into());
    }
    let snapshot = queue.snapshot();
    let attachment_notes = prepare_attachment_notes(&snapshot, &files)?;
    let parent = destination
        .parent()
        .filter(|path| path.is_absolute())
        .ok_or("请选择本机的 ZIP 保存位置。")?;
    check_destination(inspect_destination(parent, true), total_bytes)?;
    let batch_manifest = batch
        .map(|scope| {
            let mut packed = HashMap::new();
            for file in &files {
                *packed.entry(file.task_id.as_str()).or_insert(0) += 1;
            }
            batch_result::delivery_manifest(
                &snapshot,
                scope.id,
                scope.task_ids,
                &packed,
                &attachment_notes,
                include_links,
            )
        })
        .transpose()?;
    let mut draft = tempfile::Builder::new()
        .prefix(".quickdownload-delivery-")
        .tempfile_in(parent)
        .map_err(write_error)?;
    let mut archive = ZipWriter::new(draft.as_file_mut());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let total_files = files.len();
    let mut groups = HashMap::new();
    let mut recovery_owners = HashMap::new();
    let mut used_names = HashSet::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut copied_bytes = 0;
    let mut last_report = Instant::now();
    let mut manifest = b"\xef\xbb\xbf".to_vec();
    let mut checksums = Vec::new();
    let mut columns = vec!["标题", "来源", "作者", PATH_COLUMN, "大小（字节）"];
    if include_links {
        columns.push("来源链接");
    }
    columns.extend([
        FRAGMENT_WARNING_COLUMN,
        MISSING_ATTACHMENT_COLUMN,
        RECOVERED_ATTACHMENT_COLUMN,
        UNRESOLVED_ATTACHMENT_COLUMN,
        "附件来源",
        CHECKSUM_COLUMN,
    ]);
    csv_row(&mut manifest, &columns).map_err(zip_error)?;
    for (index, file) in files.into_iter().enumerate() {
        if *cancel.borrow() {
            return Err("已取消成品导出。".into());
        }
        let position = groups.len() + 1;
        let (task, folder) = match groups.entry(file.task_id) {
            Entry::Occupied(group) => group.into_mut(),
            Entry::Vacant(group) => {
                let task = queue.finished_task(group.key())?;
                let folder = format!("{position:03} - {}", safe_component(&task.item.title));
                group.insert((task, folder))
            }
        };
        let report = |completed_files, copied_bytes| {
            progress(Progress {
                current: file.name.clone(),
                completed_files,
                total_files,
                copied_bytes,
                total_bytes,
            })
        };
        report(index, copied_bytes);
        let changed = || format!("「{}」已移动或发生变化，请重新核对成品。", file.name);
        let owner: &Task = if let Some(id) = &file.recovery_task_id {
            match recovery_owners.entry(id.clone()) {
                Entry::Occupied(record) => record.into_mut(),
                Entry::Vacant(record) => {
                    record.insert(queue.finished_task(id).map_err(|_| changed())?)
                }
            }
        } else {
            &*task
        };
        let path = output_inventory::file(owner, &file.name).map_err(|_| changed())?;
        let mut input = File::open(&path).map_err(|_| changed())?;
        let metadata = input.metadata().map_err(|_| changed())?;
        let modified = metadata.modified().ok();
        if !metadata.is_file()
            || metadata.len() != file.bytes
            || modified.and_then(crate::file_times::seconds_since_epoch) != file.modified_at
        {
            return Err(changed());
        }
        let entry_name = archive_name(folder, &file.name, &mut used_names);
        archive
            .start_file(
                &entry_name,
                stored.large_file(file.bytes >= u64::from(u32::MAX)),
            )
            .map_err(archive_error)?;
        let mut remaining = file.bytes;
        let mut hash = Sha256::new();
        while remaining > 0 {
            if *cancel.borrow() {
                return Err("已取消成品导出。".into());
            }
            let count = remaining.min(buffer.len() as u64) as usize;
            let read = input.read(&mut buffer[..count]).map_err(|_| changed())?;
            if read == 0 {
                return Err(changed());
            }
            archive.write_all(&buffer[..read]).map_err(write_error)?;
            hash.update(&buffer[..read]);
            remaining -= read as u64;
            copied_bytes += read as u64;
            if last_report.elapsed() >= Duration::from_millis(125) {
                report(index, copied_bytes);
                last_report = Instant::now();
            }
        }
        if !fs::symlink_metadata(&path).is_ok_and(|info| {
            info.is_file() && info.len() == file.bytes && info.modified().ok() == modified
        }) {
            return Err(changed());
        }
        report(index + 1, copied_bytes);
        let bytes = file.bytes.to_string();
        let mut record = vec![
            task.item.title.as_str(),
            task.item.source.as_str(),
            task.item.author.as_deref().unwrap_or_default(),
            &entry_name,
            &bytes,
        ];
        let link = include_links
            .then(|| output_inventory::source_page(&task.item.url).and_then(|(_, link)| link))
            .flatten();
        if include_links {
            record.push(link.as_deref().unwrap_or_default());
        }
        record.push(fragment_warning(task.skipped_fragments));
        let missing = attachment_warning(&task.missing_attachments, &task.missing_subtitle_tracks);
        record.push(&missing);
        let attachments = attachment_notes.get(&task.id);
        record.push(
            attachments
                .map(|notes| notes.recovered.as_str())
                .unwrap_or_default(),
        );
        record.push(
            attachments
                .map(|notes| notes.unresolved.as_str())
                .unwrap_or_default(),
        );
        record.push(if file.recovery_task_id.is_some() {
            "补下载"
        } else {
            ""
        });
        let digest = hex::encode(hash.finalize());
        record.push(&digest);
        csv_row(&mut manifest, &record).map_err(zip_error)?;
        writeln!(&mut checksums, "{digest}  {entry_name}").map_err(zip_error)?;
    }
    archive
        .start_file(MANIFEST, stored)
        .map_err(archive_error)?;
    archive.write_all(&manifest).map_err(write_error)?;
    writeln!(
        &mut checksums,
        "{}  {MANIFEST}",
        hex::encode(Sha256::digest(&manifest))
    )
    .map_err(zip_error)?;
    if let Some(manifest) = batch_manifest {
        archive
            .start_file(BATCH_MANIFEST, stored)
            .map_err(archive_error)?;
        archive.write_all(&manifest).map_err(write_error)?;
        writeln!(
            &mut checksums,
            "{}  {BATCH_MANIFEST}",
            hex::encode(Sha256::digest(&manifest))
        )
        .map_err(zip_error)?;
    }
    archive
        .start_file(CHECKSUMS, stored)
        .map_err(archive_error)?;
    archive.write_all(&checksums).map_err(write_error)?;
    archive
        .finish()
        .map_err(archive_error)?
        .sync_all()
        .map_err(write_error)?;
    let bytes = draft.as_file().metadata().map_err(write_error)?.len();
    if *cancel.borrow() {
        return Err("已取消成品导出。".into());
    }
    draft
        .persist_noclobber(destination)
        .map_err(|error| write_error(error.error))?;
    let recovered_tasks = attachment_notes
        .values()
        .filter(|notes| !notes.recovered.is_empty())
        .count();
    let unresolved = attachment_notes
        .values()
        .filter(|notes| !notes.unresolved.is_empty())
        .count();
    Ok(Receipt {
        name: destination
            .file_name()
            .ok_or("保存文件名无效。")?
            .to_string_lossy()
            .into_owned(),
        files: total_files,
        bytes,
        recovered_tasks: (recovered_tasks > 0).then_some(recovered_tasks),
        tasks_with_unresolved_attachments: (unresolved > 0).then_some(unresolved),
    })
}

fn check_destination(storage: Storage, total_bytes: u64) -> Result<(), &'static str> {
    match storage {
        // Stored entries also require space for ZIP headers and the generated manifests.
        Storage::Available { free_bytes, .. } if free_bytes <= total_bytes => {
            Err("保存位置的空间不足。请更换保存位置，或减少本次打包的文件。")
        }
        Storage::Disconnected => Err("目标磁盘未连接。请重新连接，或选择其他保存位置。"),
        Storage::ReadOnly => Err("目标磁盘是只读的。请选择可写的保存位置。"),
        Storage::Missing | Storage::NotDirectory | Storage::Inaccessible => {
            Err("无法访问 ZIP 的保存文件夹。请选择其他保存位置。")
        }
        Storage::Available { .. } | Storage::Unknown => Ok(()),
    }
}

fn archive_name(folder: &str, original: &str, used: &mut HashSet<String>) -> String {
    // Inventory names already identify an allowed relative file or chapter directory.
    let (parent, leaf) = original.rsplit_once('/').unwrap_or(("", original));
    let prefix = if parent.is_empty() {
        folder.to_owned()
    } else {
        format!("{folder}/{parent}")
    };
    let (stem, extension) = leaf
        .rsplit_once('.')
        .filter(|(_, ext)| {
            (1..=20).contains(&ext.len()) && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map_or((leaf, String::new()), |(stem, ext)| {
            (stem, format!(".{ext}"))
        });
    let stem = safe_component_limited(stem, 230 - extension.len());
    let mut result = format!("{prefix}/{stem}{extension}");
    let mut suffix = 2;
    while !used.insert(result.to_lowercase()) {
        result = format!("{prefix}/{stem} ({suffix}){extension}");
        suffix += 1;
    }
    result
}

fn archive_error(error: ZipError) -> String {
    match error {
        ZipError::Io(error) => write_error(error),
        other => zip_error(other),
    }
}

fn write_error(error: io::Error) -> String {
    use io::ErrorKind;
    let message = match error.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
            "写入时保存位置的空间或配额不足。请更换位置后重新保存。"
        }
        ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => {
            "无法写入所选文件夹。请选择可写的保存位置。"
        }
        ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::NotConnected => {
            "保存位置已不可用。请重新连接磁盘，或选择其他保存位置。"
        }
        ErrorKind::AlreadyExists => "该 ZIP 文件名已被占用。请选择新的文件名。",
        _ => return zip_error(error),
    };
    message.into()
}

fn zip_error(error: impl std::fmt::Display) -> String {
    format!("无法写入成品 ZIP。{error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn destination_check_blocks_known_storage_problems_and_allows_unknown_capacity() {
        let capacity = |free_bytes| Storage::Available {
            free_bytes,
            volume: None,
        };
        assert!(check_destination(capacity(8191), 8192)
            .unwrap_err()
            .contains("空间不足"));
        assert!(check_destination(capacity(8192), 8192).is_err());
        assert!(check_destination(capacity(0), 0).is_err());
        assert!(check_destination(capacity(8193), 8192).is_ok());
        assert!(check_destination(Storage::Unknown, 8192).is_ok());
        assert!(check_destination(Storage::Disconnected, 8192)
            .unwrap_err()
            .contains("未连接"));
        assert!(check_destination(Storage::ReadOnly, 8192)
            .unwrap_err()
            .contains("只读"));
        for storage in [
            Storage::Missing,
            Storage::NotDirectory,
            Storage::Inaccessible,
        ] {
            assert!(check_destination(storage, 8192)
                .unwrap_err()
                .contains("无法访问"));
        }
    }

    #[test]
    fn io_failures_after_preflight_have_actionable_messages() {
        let error = |kind| ZipError::Io(io::Error::from(kind));
        assert!(archive_error(error(io::ErrorKind::StorageFull)).contains("空间或配额不足"));
        assert!(archive_error(error(io::ErrorKind::QuotaExceeded)).contains("空间或配额不足"));
        assert!(write_error(io::ErrorKind::ReadOnlyFilesystem.into()).contains("可写"));
        assert!(write_error(io::ErrorKind::NotConnected.into()).contains("重新连接磁盘"));
        assert!(write_error(io::ErrorKind::AlreadyExists.into()).contains("已被占用"));
    }
}
