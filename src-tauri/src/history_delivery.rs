use crate::{
    batch_result,
    engine::{safe_component, safe_component_limited, INPUT_LIMIT},
    history_export::csv_row,
    model::MAX_SAFE_JSON_INTEGER,
    output_inventory::{self, OutputFile},
    queue::Queue,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

const MAX_FILES: usize = 5000;
const BATCH_TASK_LIMIT: usize = 1000;
const MANIFEST: &str = "成品清单.csv";
const BATCH_MANIFEST: &str = "批次清单.csv";
pub(crate) const CHECKSUMS: &str = "SHA256SUMS.txt";
const CHECKSUM_COLUMN: &str = "SHA-256";

mod verification;
pub(crate) use verification::{verify, Verification};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PreviewGroup {
    task_id: String,
    title: String,
    files: Vec<OutputFile>,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    groups: Vec<PreviewGroup>,
    warnings: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Selection {
    task_id: String,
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
pub(crate) struct Receipt {
    name: String,
    files: usize,
    bytes: u64,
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
    let batch_snapshot = batch_id
        .map(|id| {
            let snapshot = queue.snapshot();
            if !snapshot.download_batches.contains_key(id) {
                return Err("此批次已移除，请刷新批次结果。");
            }
            Ok(snapshot)
        })
        .transpose()?;
    let batch_tasks: HashMap<_, _> = batch_snapshot
        .iter()
        .flat_map(|snapshot| snapshot.tasks.iter())
        .filter(|task| {
            task.batch_id.as_deref() == batch_id && task.status == crate::model::Status::Done
        })
        .map(|task| (task.id.as_str(), task))
        .collect();
    let mut result = Preview {
        groups: Vec::new(),
        warnings: Vec::new(),
    };
    let mut seen = HashSet::new();
    let mut count = 0;
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let task = if batch_id.is_some() {
            batch_tasks.get(id.as_str()).copied().cloned()
        } else {
            queue.finished_task(&id).ok()
        };
        let Some(task) = task else {
            result.warnings.push("有一项下载历史已无法访问。".into());
            continue;
        };
        let title = &task.item.title;
        match output_inventory::inventory(&task) {
            Ok(inventory) if !inventory.files.is_empty() => {
                if inventory.missing_primary {
                    result
                        .warnings
                        .push(format!("「{title}」的部分主成品已无法访问。"));
                }
                count += inventory.files.len();
                if count > MAX_FILES {
                    return Err(format!(
                        "本次最多核对 {MAX_FILES} 个文件，请减少任务后重试。"
                    ));
                }
                result.groups.push(PreviewGroup {
                    task_id: id,
                    title: title.clone(),
                    files: inventory.files,
                });
            }
            Ok(_) => result.warnings.push(format!("「{title}」没有可用的成品。")),
            Err(error) => result.warnings.push(format!("「{title}」{error}")),
        }
    }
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
        if !selected.insert((file.task_id.as_str(), file.name.as_str())) {
            return Err("请为同一任务选择不同的成品文件。".into());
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
    let batch_manifest = batch
        .map(|scope| {
            let mut packed = HashMap::new();
            for file in &files {
                *packed.entry(file.task_id.as_str()).or_insert(0) += 1;
            }
            batch_result::delivery_manifest(
                &queue.snapshot(),
                scope.id,
                scope.task_ids,
                &packed,
                include_links,
            )
        })
        .transpose()?;
    let parent = destination
        .parent()
        .filter(|path| path.is_absolute())
        .ok_or("请选择本机的 ZIP 保存位置。")?;
    let mut draft = tempfile::Builder::new()
        .prefix(".quickdownload-delivery-")
        .tempfile_in(parent)
        .map_err(zip_error)?;
    let mut archive = ZipWriter::new(draft.as_file_mut());
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let total_files = files.len();
    let mut groups = HashMap::new();
    let mut used_names = HashSet::new();
    let mut buffer = vec![0u8; 256 * 1024];
    let mut copied_bytes = 0;
    let mut last_report = Instant::now();
    let mut manifest = b"\xef\xbb\xbf".to_vec();
    let mut checksums = Vec::new();
    let mut columns = vec!["标题", "来源", "作者", "压缩包内路径", "大小（字节）"];
    if include_links {
        columns.push("来源链接");
    }
    columns.push(CHECKSUM_COLUMN);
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
        let path = output_inventory::file(task, &file.name).map_err(|_| changed())?;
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
            .map_err(zip_error)?;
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
            archive.write_all(&buffer[..read]).map_err(zip_error)?;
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
        let digest = hex::encode(hash.finalize());
        record.push(&digest);
        csv_row(&mut manifest, &record).map_err(zip_error)?;
        writeln!(&mut checksums, "{digest}  {entry_name}").map_err(zip_error)?;
    }
    archive.start_file(MANIFEST, stored).map_err(zip_error)?;
    archive.write_all(&manifest).map_err(zip_error)?;
    writeln!(
        &mut checksums,
        "{}  {MANIFEST}",
        hex::encode(Sha256::digest(&manifest))
    )
    .map_err(zip_error)?;
    if let Some(manifest) = batch_manifest {
        archive
            .start_file(BATCH_MANIFEST, stored)
            .map_err(zip_error)?;
        archive.write_all(&manifest).map_err(zip_error)?;
        writeln!(
            &mut checksums,
            "{}  {BATCH_MANIFEST}",
            hex::encode(Sha256::digest(&manifest))
        )
        .map_err(zip_error)?;
    }
    archive.start_file(CHECKSUMS, stored).map_err(zip_error)?;
    archive.write_all(&checksums).map_err(zip_error)?;
    archive
        .finish()
        .map_err(zip_error)?
        .sync_all()
        .map_err(zip_error)?;
    let bytes = draft.as_file().metadata().map_err(zip_error)?.len();
    if *cancel.borrow() {
        return Err("已取消成品导出。".into());
    }
    draft
        .persist_noclobber(destination)
        .map_err(|error| zip_error(error.error))?;
    Ok(Receipt {
        name: destination
            .file_name()
            .ok_or("保存文件名无效。")?
            .to_string_lossy()
            .into_owned(),
        files: total_files,
        bytes,
    })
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

fn zip_error(error: impl std::fmt::Display) -> String {
    format!("无法写入成品 ZIP。{error}")
}
