use crate::{
    live_recording,
    model::{DownloadOptions, MediaItem, Mode, Task},
};
use rusqlite::{Connection, OptionalExtension, Transaction};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;

const MAX_IMPORT_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveInfo {
    pub count: i64,
    pub skipping: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub added: usize,
    pub invalid: usize,
    pub info: ArchiveInfo,
}

pub fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS download_archive (entry TEXT PRIMARY KEY);
         CREATE TABLE IF NOT EXISTS pending_download_archive (
            task_id TEXT NOT NULL, entry TEXT NOT NULL, PRIMARY KEY(task_id, entry)
         );
         CREATE TABLE IF NOT EXISTS download_archive_settings (
            id INTEGER PRIMARY KEY CHECK (id = 1), skipping INTEGER NOT NULL
         );
         INSERT OR IGNORE INTO download_archive_settings (id, skipping) VALUES (1, 0);",
    )
}

pub fn info(db: &Connection) -> rusqlite::Result<ArchiveInfo> {
    db.query_row(
        "SELECT (SELECT count(*) FROM download_archive), skipping FROM download_archive_settings WHERE id = 1",
        [],
        |row| Ok(ArchiveInfo { count: row.get(0)?, skipping: row.get(1)? }),
    )
}

pub fn set_skipping(db: &Connection, skipping: bool) -> rusqlite::Result<ArchiveInfo> {
    db.execute(
        "UPDATE download_archive_settings SET skipping = ?1 WHERE id = 1",
        [skipping],
    )?;
    info(db)
}

pub fn all_entries(db: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut query = db.prepare("SELECT entry FROM download_archive ORDER BY entry")?;
    let rows = query.query_map([], |row| row.get(0))?;
    rows.collect()
}

pub(crate) fn skipping_enabled(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT skipping FROM download_archive_settings WHERE id = 1",
        [],
        |row| row.get(0),
    )
}

pub(crate) fn stored_text(db: &Connection) -> rusqlite::Result<Option<Arc<str>>> {
    let entries = all_entries(db)?;
    Ok((!entries.is_empty()).then(|| Arc::from(archive_text(&entries))))
}

pub(crate) fn metadata_keys(document: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    let extractor = ["extractor_key", "ie_key"]
        .into_iter()
        .find_map(|key| document[key].as_str().filter(|key| !key.is_empty()));
    if let Some((extractor, id)) = extractor.zip(document["id"].as_str()) {
        if let Some(entry) = archive_entry(extractor, id) {
            keys.push(entry);
        }
    }
    for entry in document["_old_archive_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .take(7)
    {
        if let Some(entry) = entry
            .as_str()
            .and_then(|value| value.split_once(' '))
            .and_then(|(extractor, id)| archive_entry(extractor, id))
        {
            if !keys.contains(&entry) {
                keys.push(entry);
            }
        }
    }
    keys
}

pub(crate) fn contains_item(db: &Connection, item: &MediaItem) -> rusqlite::Result<bool> {
    contains_keys(db, &item.archive_keys)
}

pub(crate) fn contains_keys(db: &Connection, keys: &[String]) -> rusqlite::Result<bool> {
    if keys.is_empty() {
        return Ok(false);
    }
    let mut lookup = db.prepare_cached("SELECT 1 FROM download_archive WHERE entry = ?1")?;
    for key in keys.iter().take(8) {
        if lookup.query_row([key], |_| Ok(())).optional()?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn eligible(task: &Task) -> bool {
    task.batch_merge.is_none() && eligible_media(&task.options, &task.item)
}

pub fn eligible_media(options: &DownloadOptions, item: &MediaItem) -> bool {
    (options.wants_video() || options.mode == Mode::Audio)
        && !options.has_clips()
        && options.remove_ranges.is_empty()
        && options.hls_sections.is_empty()
        && options.advanced.chapter_filter().is_none()
        && !live_recording::can_record(options, item)
}

fn parse_entries(text: &str) -> (BTreeSet<String>, usize) {
    let mut entries = BTreeSet::new();
    let mut invalid = 0;
    for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let entry = line
            .split_once(' ')
            .and_then(|(extractor, id)| archive_entry(extractor, id));
        match entry {
            Some(entry) => {
                entries.insert(entry);
            }
            None => invalid += 1,
        }
    }
    (entries, invalid)
}

fn archive_entry(extractor: &str, id: &str) -> Option<String> {
    let id = id.trim();
    (extractor
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphabetic)
        && extractor.len() <= 100
        && extractor
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
        && !id.is_empty()
        && id.len() <= 4096
        && !id.chars().any(char::is_control))
    .then(|| format!("{} {id}", extractor.to_ascii_lowercase()))
}

pub fn read_import(path: &Path) -> Result<(BTreeSet<String>, usize), String> {
    let metadata = fs::metadata(path).map_err(|error| format!("无法读取归档文件。{error}"))?;
    if !metadata.is_file() || metadata.len() > MAX_IMPORT_BYTES {
        return Err("请选择小于 32 MB 的 yt-dlp 文本归档文件".into());
    }
    let file = File::open(path).map_err(|error| format!("无法打开归档文件。{error}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("无法读取归档文件。{error}"))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err("归档文件超过 32 MB".into());
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| "请选择 UTF-8 编码的 yt-dlp 归档")?;
    let (entries, invalid) = parse_entries(text);
    if entries.is_empty() {
        return Err("文件中没有有效的 yt-dlp 归档条目".into());
    }
    Ok((entries, invalid))
}

pub fn import(
    db: &mut Connection,
    entries: BTreeSet<String>,
    invalid: usize,
) -> rusqlite::Result<ImportReport> {
    let transaction = db.transaction()?;
    let mut added = 0;
    {
        let mut insert =
            transaction.prepare("INSERT OR IGNORE INTO download_archive (entry) VALUES (?1)")?;
        for entry in entries {
            added += insert.execute([entry])?;
        }
    }
    transaction.commit()?;
    Ok(ImportReport {
        added,
        invalid,
        info: info(db)?,
    })
}

fn archive_text(entries: &[String]) -> String {
    let mut text = entries.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    text
}

pub fn write_export(path: &Path, entries: &[String]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|_| path.is_absolute())
        .ok_or("请选择本机归档保存位置")?;
    let replace = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => return Err("请选择普通文件作为归档保存位置".into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("无法读取归档保存位置。{error}")),
    };
    let mut temporary = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("无法创建归档文件。{error}"))?;
    temporary
        .write_all(archive_text(entries).as_bytes())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| format!("无法写入归档文件。{error}"))?;
    if replace {
        temporary.persist(path)
    } else {
        temporary.persist_noclobber(path)
    }
    .map_err(|error| format!("无法保存归档文件。{}", error.error))?;
    Ok(())
}

pub fn stage(db: &mut Connection, task_id: &str, entries: &[String]) -> rusqlite::Result<()> {
    let transaction = db.transaction()?;
    transaction.execute(
        "DELETE FROM pending_download_archive WHERE task_id = ?1",
        [task_id],
    )?;
    {
        let mut insert = transaction.prepare(
            "INSERT OR IGNORE INTO pending_download_archive (task_id, entry) VALUES (?1, ?2)",
        )?;
        for entry in entries {
            insert.execute((task_id, entry))?;
        }
    }
    transaction.commit()
}

pub fn finish_pending(
    transaction: &Transaction<'_>,
    task_id: &str,
    saved: bool,
) -> rusqlite::Result<()> {
    if saved {
        transaction.execute(
            "INSERT OR IGNORE INTO download_archive (entry) SELECT entry FROM pending_download_archive WHERE task_id = ?1",
            [task_id],
        )?;
    }
    transaction.execute(
        "DELETE FROM pending_download_archive WHERE task_id = ?1",
        [task_id],
    )?;
    Ok(())
}

pub struct WorkerArchive {
    directory: TempDir,
    original_size: u64,
}

impl WorkerArchive {
    pub fn prepare(initial: Option<&str>) -> Result<Self, String> {
        let directory = tempfile::Builder::new()
            .prefix("quickdownload-archive-")
            .tempdir()
            .map_err(|error| format!("无法准备下载归档。{error}"))?;
        let initial = initial.unwrap_or("");
        let archive = Self {
            directory,
            original_size: initial.len() as u64,
        };
        fs::write(archive.path(), initial).map_err(|error| format!("无法准备下载归档。{error}"))?;
        Ok(archive)
    }

    pub fn path(&self) -> PathBuf {
        self.directory.path().join("archive.txt")
    }

    pub fn new_entries(&self) -> std::io::Result<Vec<String>> {
        let mut file = File::open(self.path())?;
        file.seek(SeekFrom::Start(self.original_size))?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(parse_entries(&text).0.into_iter().collect())
    }
}
