use crate::{
    model::{DownloadOptions, Mode},
    output_inventory::check_directory,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};
use tokio::sync::watch;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

const WORK: &str = ".quickdownload-fragment-work";
pub(crate) const ARCHIVE_MARKER: &str = "quickdownload/source-fragments/1";
pub(crate) const MANIFEST: &str = "fragments.json";

pub(crate) fn enabled(options: &DownloadOptions) -> bool {
    options.transfer.keep_fragments
        && (options.wants_video() || options.mode == Mode::Audio)
        && !options.has_clips()
        && !options.record_live
        && options.live_limit_seconds.is_none()
        && !options.advanced.live_from_start
        && options.advanced.wait_for_video.is_none()
        && options.advanced.chapter_filter().is_none()
}

pub(crate) fn archive_name(ascii: bool) -> &'static str {
    if ascii {
        "source-fragments.zip"
    } else {
        "原始分片.zip"
    }
}

pub(crate) fn prepare(staging: &Path) -> Result<PathBuf, String> {
    let directory = staging.join(WORK);
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(fragment_error(error)),
    }
    check_directory(&directory, true)?;
    Ok(directory)
}

struct Fragment {
    path: PathBuf,
    bytes: u64,
    modified: Option<std::time::SystemTime>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    source_file: String,
    index: u64,
    file: String,
    bytes: u64,
    sha256: String,
}

fn fragment_name(name: &str) -> Option<(&str, u64)> {
    let (source, suffix) = name.rsplit_once(".part-Frag")?;
    if source.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index = suffix.parse::<u64>().ok()?;
    (index.to_string() == suffix).then_some((source, index))
}

fn set_of_fragments(
    work: &Path,
    cancel: &watch::Receiver<bool>,
) -> Result<BTreeMap<(String, u64), Fragment>, String> {
    let mut result = BTreeMap::new();
    for entry in fs::read_dir(work).map_err(fragment_error)? {
        check_cancel(cancel)?;
        let entry = entry.map_err(fragment_error)?;
        let name = entry.file_name();
        let Some((source, index)) = name.to_str().and_then(fragment_name) else {
            continue;
        };
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).map_err(fragment_error)?;
        if !metadata.is_file() {
            return Err("原始分片的暂存位置已发生变化。".into());
        }
        result.insert(
            (source.to_owned(), index),
            Fragment {
                path,
                bytes: metadata.len(),
                modified: metadata.modified().ok(),
            },
        );
    }
    Ok(result)
}

fn saved_archive(
    path: &Path,
    fragments: &BTreeMap<(String, u64), Fragment>,
    cancel: &watch::Receiver<bool>,
) -> Result<bool, String> {
    let metadata = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(fragment_error(error)),
        Ok(metadata) => metadata,
    };
    let occupied = || "原始分片 ZIP 的文件名已被占用。请调整成品文件名后重试。".to_owned();
    if !metadata.is_file() {
        return Err(occupied());
    }
    let archive = File::open(path).map_err(fragment_error)?;
    let mut archive = ZipArchive::new(archive).map_err(|_| occupied())?;
    if archive.comment() != ARCHIVE_MARKER.as_bytes() {
        return Err(occupied());
    }
    let document = archive.by_name(MANIFEST).map_err(fragment_error)?;
    let saved: Vec<Entry> = serde_json::from_reader(document).map_err(fragment_error)?;
    let saved: BTreeMap<_, _> = saved
        .into_iter()
        .map(|entry| {
            (
                (entry.source_file, entry.index),
                (entry.bytes, entry.sha256),
            )
        })
        .collect();
    let mut buffer = vec![0u8; 256 * 1024];
    for (key, fragment) in fragments {
        check_cancel(cancel)?;
        let changed = || "已有 ZIP 与暂存分片不一致，请调整选项后重试。".to_owned();
        let (bytes, hash) = saved.get(key).ok_or_else(changed)?;
        if *bytes != fragment.bytes
            || *hash != copy_fragment(fragment, &mut io::sink(), &mut buffer, cancel)?
        {
            return Err(changed());
        }
    }
    Ok(true)
}

pub(crate) fn finish(
    staging: &Path,
    work: &Path,
    ascii: bool,
    cancel: &watch::Receiver<bool>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    check_directory(work, true)?;
    let fragments = set_of_fragments(work, cancel)?;
    if !fragments.is_empty() {
        let path = staging.join(archive_name(ascii));
        if !saved_archive(&path, &fragments, cancel)? {
            write_archive(work, &path, fragments, cancel)?;
        }
    }
    // A pause after committing the ZIP can leave the work directory for a retry to clean up.
    check_cancel(cancel)?;
    fs::remove_dir_all(work).map_err(fragment_error)
}

fn write_archive(
    work: &Path,
    path: &Path,
    fragments: BTreeMap<(String, u64), Fragment>,
    cancel: &watch::Receiver<bool>,
) -> Result<(), String> {
    let mut draft = tempfile::Builder::new()
        .prefix(".fragments-")
        .tempfile_in(work)
        .map_err(fragment_error)?;
    let mut zip = ZipWriter::new(draft.as_file_mut());
    zip.set_comment(ARCHIVE_MARKER).map_err(fragment_error)?;
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut manifest = Vec::with_capacity(fragments.len());
    let mut buffer = vec![0u8; 256 * 1024];
    let mut group = 0;
    let mut previous = String::new();
    for ((source_file, index), fragment) in fragments {
        check_cancel(cancel)?;
        if source_file != previous {
            group += 1;
            previous.clone_from(&source_file);
        }
        let file = format!("segments/{group:03}/{index:06}.bin");
        zip.start_file(
            &file,
            stored.large_file(fragment.bytes >= u64::from(u32::MAX)),
        )
        .map_err(fragment_error)?;
        let sha256 = copy_fragment(&fragment, &mut zip, &mut buffer, cancel)?;
        manifest.push(Entry {
            source_file,
            index,
            file,
            bytes: fragment.bytes,
            sha256,
        });
    }
    let bytes = serde_json::to_vec(&manifest).map_err(fragment_error)?;
    zip.start_file(
        MANIFEST,
        stored.large_file(bytes.len() as u64 >= u64::from(u32::MAX)),
    )
    .map_err(fragment_error)?;
    zip.write_all(&bytes).map_err(fragment_error)?;
    zip.start_file(crate::history_delivery::CHECKSUMS, stored)
        .map_err(fragment_error)?;
    for entry in manifest {
        writeln!(zip, "{}  {}", entry.sha256, entry.file).map_err(fragment_error)?;
    }
    writeln!(zip, "{}  {MANIFEST}", hex::encode(Sha256::digest(bytes))).map_err(fragment_error)?;
    zip.finish().map_err(fragment_error)?;
    draft.as_file().sync_all().map_err(fragment_error)?;
    check_cancel(cancel)?;
    draft.persist_noclobber(path).map_err(fragment_error)?;
    Ok(())
}

fn copy_fragment(
    fragment: &Fragment,
    output: &mut impl Write,
    buffer: &mut [u8],
    cancel: &watch::Receiver<bool>,
) -> Result<String, String> {
    let changed = || "原始分片在打包期间发生变化。".to_owned();
    let matches = |metadata: &fs::Metadata| {
        metadata.is_file()
            && metadata.len() == fragment.bytes
            && metadata.modified().ok() == fragment.modified
    };
    if !fs::symlink_metadata(&fragment.path).is_ok_and(|metadata| matches(&metadata)) {
        return Err(changed());
    }
    let input = File::open(&fragment.path).map_err(|_| changed())?;
    let mut reader = input.take(fragment.bytes);
    let mut hash = Sha256::new();
    while reader.limit() > 0 {
        check_cancel(cancel)?;
        let count = reader.read(buffer).map_err(|_| changed())?;
        if count == 0 {
            return Err(changed());
        }
        output.write_all(&buffer[..count]).map_err(fragment_error)?;
        hash.update(&buffer[..count]);
    }
    if !reader
        .get_ref()
        .metadata()
        .is_ok_and(|metadata| matches(&metadata))
    {
        return Err(changed());
    }
    Ok(hex::encode(hash.finalize()))
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() {
        Err("任务已暂停".into())
    } else {
        Ok(())
    }
}

fn fragment_error(error: impl std::fmt::Display) -> String {
    format!("无法保存原始分片。{error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragment_archive_can_recover_after_cancellation_and_never_overwrites() {
        let stage = tempfile::tempdir().unwrap();
        let root = stage.path();
        let work = prepare(root).unwrap();
        let first = work.join("lesson.f12.mp4.part-Frag1");
        fs::write(&first, b"complete video").unwrap();
        fs::write(work.join("lesson.f12.mp4.part-Frag2.part"), b"partial").unwrap();
        fs::write(work.join("lesson.f12.mp4.ytdl"), b"resume journal").unwrap();
        fs::write(work.join("lesson.m4a.part-Frag3"), b"complete audio").unwrap();
        let (controller, cancel) = watch::channel(true);
        assert!(finish(root, &work, true, &cancel).is_err());
        assert!(first.is_file());
        let output = root.join(archive_name(true));
        assert!(!output.exists());
        controller.send_replace(false);
        fs::write(&output, b"unrelated data").unwrap();
        assert!(finish(root, &work, true, &cancel)
            .unwrap_err()
            .contains("文件名已被占用"));
        assert_eq!(fs::read(&output).unwrap(), b"unrelated data");
        fs::remove_file(&output).unwrap();

        let fragments = set_of_fragments(&work, &cancel).unwrap();
        assert_eq!(fragments.len(), 2);
        write_archive(&work, &output, fragments, &cancel).unwrap();
        let written = fs::read(&output).unwrap();
        let mut archive = ZipArchive::new(File::open(&output).unwrap()).unwrap();
        let manifest: Vec<Entry> =
            serde_json::from_reader(archive.by_name("fragments.json").unwrap()).unwrap();
        assert_eq!(manifest[0].index, 1);
        assert_eq!(manifest[1].index, 3);
        assert_eq!(archive.len(), 4);
        drop(archive);
        fs::write(&first, b"different raw!").unwrap();
        assert!(finish(root, &work, true, &cancel)
            .unwrap_err()
            .contains("已有 ZIP 与暂存分片不一致"));
        assert!(first.is_file());
        fs::write(&first, b"complete video").unwrap();
        finish(root, &work, true, &cancel).unwrap();
        assert!(!work.exists());
        assert_eq!(fs::read(output).unwrap(), written);
    }
}
