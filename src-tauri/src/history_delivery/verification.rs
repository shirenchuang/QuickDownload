use super::{
    Progress, BATCH_MANIFEST, CHECKSUMS, CHECKSUM_COLUMN, MANIFEST, MAX_FILES, PATH_COLUMN,
    RECOVERED_ATTACHMENT_COLUMN, UNRESOLVED_ATTACHMENT_COLUMN,
};
use crate::{
    history_export::{FRAGMENT_WARNING_COLUMN, FRAGMENT_WARNING_TEXT},
    model::MAX_SAFE_JSON_INTEGER,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::watch;
use zip::{unstable::read::ZipIterable, CompressionMethod, ZipArchive};

const MAX_MEMBER_BYTES: usize = 1024;
const MAX_CHECKSUM_MEMBERS: usize = MAX_FILES + 2;
const MAX_CHECKSUM_BYTES: usize = (64 + 2 + MAX_MEMBER_BYTES + 2) * MAX_CHECKSUM_MEMBERS;
const MAX_REPORTED_ISSUES: usize = 50;
const MAX_SOURCE_NOTICE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ATTACHMENT_DETAILS: usize = 30;
const MAX_ATTACHMENT_DETAIL_CHARS: usize = 1000;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Verification {
    name: String,
    method: Method,
    files: usize,
    issue_count: usize,
    issues: Vec<Issue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source_warning_files: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    attachment_coverage: Option<AttachmentCoverage>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AttachmentCoverage {
    recovered_tasks: usize,
    unresolved_tasks: usize,
    unresolved: Vec<AttachmentGap>,
}

#[derive(Debug, Serialize)]
struct AttachmentGap {
    folder: String,
    missing: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Method {
    Sha256,
    Crc32,
}

#[derive(Debug, Serialize)]
struct Issue {
    name: String,
    reason: &'static str,
}

impl Verification {
    fn report_issue(&mut self, name: String, reason: &'static str) {
        self.issue_count += 1;
        if self.issues.len() < MAX_REPORTED_ISSUES {
            self.issues.push(Issue { name, reason });
        }
    }
}

pub(crate) fn verify(
    path: &Path,
    cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Verification, String> {
    let check_cancelled = || {
        if *cancel.borrow() {
            Err("已停止校验 ZIP。".to_owned())
        } else {
            Ok(())
        }
    };
    check_cancelled()?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return Err("请选择本地 ZIP 文件。".into());
    }
    let before = fs::metadata(path).map_err(|_| "无法访问选中的 ZIP 文件。")?;
    if !before.is_file() {
        return Err("请选择本地 ZIP 文件。".into());
    }
    let mut file = File::open(path).map_err(|_| "无法访问选中的 ZIP 文件。")?;
    let invalid_zip = "ZIP 目录或文件头无法读取。请核对文件是否已完整传输。";
    // Check the entry count before allocating the index used for verification.
    let entry_count = ZipIterable::try_new(&mut file, Default::default())
        .map_err(|_| invalid_zip)?
        .len();
    if !(1..=MAX_CHECKSUM_MEMBERS + 1).contains(&entry_count) {
        return Err("ZIP 中的文件数量超出成品校验范围。".into());
    }
    let mut archive = ZipArchive::new(file).map_err(|_| invalid_zip)?;
    if archive.len() != entry_count
        || archive.has_duplicate_names()
        || archive.has_overlapping_entries().map_err(|_| invalid_zip)?
    {
        return Err("ZIP 目录包含重复或重叠的文件条目。".into());
    }
    let fragments = archive.comment() == crate::source_fragments::ARCHIVE_MARKER.as_bytes();
    let manifest_name = if fragments {
        crate::source_fragments::MANIFEST
    } else {
        MANIFEST
    };

    let mut members = Vec::new();
    let mut folded_names = HashSet::new();
    let mut has_manifest = false;
    let mut has_batch_manifest = false;
    let mut has_checksums = false;
    let mut total_bytes = 0u64;
    for index in 0..archive.len() {
        check_cancelled()?;
        let entry = archive.by_index_data(index).map_err(|_| invalid_zip)?;
        let name = entry.name().map_err(|_| invalid_zip)?.into_owned();
        if !safe_member_name(&name) || !folded_names.insert(name.to_lowercase()) {
            return Err("ZIP 文件路径无效或重复。".into());
        }
        if !entry.is_file()
            || entry.encrypted()
            || entry.compression() != CompressionMethod::Stored
            || entry.size() != entry.compressed_size()
        {
            return Err("ZIP 含有 QuickDownload 成品包不使用的压缩、加密或链接条目。".into());
        }
        if name == CHECKSUMS {
            has_checksums = true;
            continue;
        }
        has_manifest |= name == manifest_name;
        has_batch_manifest |= name == BATCH_MANIFEST;
        total_bytes = total_bytes
            .checked_add(entry.size())
            .filter(|&bytes| bytes <= MAX_SAFE_JSON_INTEGER)
            .ok_or("ZIP 中的文件体积超出成品校验范围。")?;
        members.push((index, name, entry.size()));
    }
    if !has_manifest && !has_checksums {
        return Err("请选择带有成品清单的 QuickDownload ZIP。".into());
    }
    if fragments && (!has_manifest || !has_checksums) {
        return Err("分片 ZIP 缺少分片清单或 SHA-256 校验清单。".into());
    }
    if members.len() > MAX_FILES + usize::from(has_manifest) + usize::from(has_batch_manifest) {
        return Err("ZIP 中的成品数量超出校验范围。".into());
    }
    let mut expected = if has_checksums {
        read_checksums(&mut archive, manifest_name)?
    } else {
        check_legacy_manifest(&mut archive)?;
        if members.len() < 2 {
            return Err("ZIP 中没有可校验的成品文件。".into());
        }
        BTreeMap::new()
    };
    let mut result = Verification {
        name: path
            .file_name()
            .ok_or("ZIP 文件名无效。")?
            .to_string_lossy()
            .into_owned(),
        method: if has_checksums {
            Method::Sha256
        } else {
            Method::Crc32
        },
        files: 0,
        issue_count: 0,
        issues: Vec::new(),
        source_warning_files: None,
        attachment_coverage: None,
    };
    let verify_source_notices = has_checksums && !fragments;
    let mut verified_manifest = None;
    let mut verified_files = HashSet::new();
    let total_files = members.len();
    let mut copied_bytes = 0;
    let mut last_report = Instant::now();
    let mut buffer = vec![0; 256 * 1024];
    for (completed_files, (index, name, size)) in members.into_iter().enumerate() {
        check_cancelled()?;
        let report = |completed_files, copied_bytes| {
            progress(Progress {
                current: name.clone(),
                completed_files,
                total_files,
                copied_bytes,
                total_bytes,
            })
        };
        report(completed_files, copied_bytes);
        let digest = expected.remove(&name);
        let mut read_bytes = 0;
        let valid = (|| {
            let mut entry = archive
                .by_index(index)
                .map_err(|_| "无法读取 ZIP 中的文件")?;
            let mut hash = digest.map(|_| Sha256::new());
            loop {
                if *cancel.borrow() {
                    return Err("已停止校验 ZIP");
                }
                let count = entry
                    .read(&mut buffer)
                    .map_err(|_| "文件内容损坏或无法读取")?;
                if count == 0 {
                    break;
                }
                read_bytes += count as u64;
                if let Some(hash) = hash.as_mut() {
                    hash.update(&buffer[..count]);
                }
                if last_report.elapsed() >= Duration::from_millis(125) {
                    report(completed_files, copied_bytes + read_bytes);
                    last_report = Instant::now();
                }
            }
            if read_bytes != size {
                return Err("文件大小与 ZIP 目录不一致");
            }
            if has_checksums && digest.is_none() {
                return Err("校验清单未列出此文件");
            }
            if let Some((hash, expected)) = hash.zip(digest) {
                if hash.finalize().as_slice() != expected {
                    return Err("SHA-256 与校验清单不一致");
                }
            }
            Ok(())
        })();
        check_cancelled()?;
        copied_bytes += size;
        report(completed_files + 1, copied_bytes);
        match valid {
            Ok(()) => {
                result.files += 1;
                if verify_source_notices {
                    match name.as_str() {
                        MANIFEST => verified_manifest = Some(index),
                        BATCH_MANIFEST => {}
                        _ => {
                            verified_files.insert(name);
                        }
                    }
                }
            }
            Err(reason) => result.report_issue(name, reason),
        }
    }
    for name in expected.into_keys() {
        result.report_issue(name, "ZIP 中缺少此文件");
    }
    if let Some((warnings, coverage)) = verified_manifest.and_then(|index| {
        source_notices(&mut archive, index, verified_files, result.issue_count == 0)
    }) {
        result.source_warning_files = (warnings > 0).then_some(warnings);
        result.attachment_coverage = coverage;
    }
    check_cancelled()?;
    if !fs::metadata(path).is_ok_and(|after| {
        after.is_file()
            && after.len() == before.len()
            && after.modified().ok() == before.modified().ok()
    }) {
        return Err("校验期间 ZIP 文件发生变化。请重新选择。".into());
    }
    Ok(result)
}

fn source_notices(
    archive: &mut ZipArchive<File>,
    manifest_index: usize,
    mut verified_files: HashSet<String>,
    all_files_valid: bool,
) -> Option<(usize, Option<AttachmentCoverage>)> {
    let entry = archive.by_index(manifest_index).ok()?;
    if entry.size() > MAX_SOURCE_NOTICE_BYTES {
        return None;
    }
    let mut reader = csv::Reader::from_reader(entry.take(MAX_SOURCE_NOTICE_BYTES));
    let headers = reader.headers().ok()?;
    let column = |name| headers.iter().position(|field| field == name);
    let path = column(PATH_COLUMN)?;
    let warning = column(FRAGMENT_WARNING_COLUMN);
    let attachment_columns = all_files_valid
        .then(|| column(RECOVERED_ATTACHMENT_COLUMN).zip(column(UNRESOLVED_ATTACHMENT_COLUMN)))
        .flatten();
    let mut folders = BTreeMap::new();
    let mut coverage_valid = attachment_columns.is_some();
    let mut warnings = 0;
    for (index, record) in reader.records().enumerate() {
        if index >= MAX_FILES {
            return None;
        }
        let record = record.ok()?;
        let member = record.get(path)?;
        if !verified_files.remove(member) {
            coverage_valid = false;
            continue;
        }
        if warning.and_then(|index| record.get(index)) == Some(FRAGMENT_WARNING_TEXT) {
            warnings += 1;
        }
        if let Some((recovered, unresolved)) = attachment_columns.filter(|_| coverage_valid) {
            if let Some((folder, _)) = member.split_once('/') {
                let labels = (
                    record.get(recovered)?.trim(),
                    record.get(unresolved)?.trim(),
                );
                let group = folders
                    .entry(folder.to_owned())
                    .or_insert_with(|| (labels.0.to_owned(), labels.1.to_owned()));
                coverage_valid = (group.0.as_str(), group.1.as_str()) == labels;
            } else {
                coverage_valid = false;
            }
        }
    }
    if !coverage_valid || !verified_files.is_empty() {
        return Some((warnings, None));
    }
    let mut coverage = AttachmentCoverage {
        recovered_tasks: 0,
        unresolved_tasks: 0,
        unresolved: Vec::new(),
    };
    for (folder, (recovered, missing)) in folders {
        coverage.recovered_tasks += usize::from(!recovered.is_empty());
        if !missing.is_empty() {
            coverage.unresolved_tasks += 1;
            if coverage.unresolved.len() < MAX_ATTACHMENT_DETAILS {
                let missing = match missing.char_indices().nth(MAX_ATTACHMENT_DETAIL_CHARS) {
                    Some((end, _)) => format!("{}…", &missing[..end]),
                    None => missing,
                };
                coverage.unresolved.push(AttachmentGap { folder, missing });
            }
        }
    }
    Some((warnings, Some(coverage)))
}

fn check_legacy_manifest(archive: &mut ZipArchive<File>) -> Result<(), String> {
    let error = "ZIP 中的 CSV 成品清单无法读取。";
    let entry = archive.by_name(MANIFEST).map_err(|_| error)?;
    let mut header = Vec::new();
    BufReader::new(entry.take(1024))
        .read_until(b'\n', &mut header)
        .map_err(|_| error)?;
    let header = std::str::from_utf8(&header).map_err(|_| error)?;
    if header
        .trim_end()
        .ends_with(&format!(",\"{CHECKSUM_COLUMN}\""))
    {
        return Err("成品 ZIP 缺少 SHA-256 校验清单。".into());
    }
    Ok(())
}

fn safe_member_name(name: &str) -> bool {
    name.len() <= MAX_MEMBER_BYTES
        && !name
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\\' | ':'))
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn read_checksums(
    archive: &mut ZipArchive<File>,
    manifest: &str,
) -> Result<BTreeMap<String, [u8; 32]>, String> {
    let invalid = "ZIP 中的 SHA-256 校验清单无法读取或格式不正确。";
    let entry = archive.by_name(CHECKSUMS).map_err(|_| invalid)?;
    if entry.size() > MAX_CHECKSUM_BYTES as u64 {
        return Err(invalid.into());
    }
    let mut text = String::new();
    entry
        .take(MAX_CHECKSUM_BYTES as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| invalid)?;
    if text.len() > MAX_CHECKSUM_BYTES {
        return Err(invalid.into());
    }
    let mut expected = BTreeMap::new();
    for line in text.lines() {
        let (hex, name) = line.split_once("  ").ok_or(invalid)?;
        let mut digest = [0; 32];
        if expected.len() >= MAX_CHECKSUM_MEMBERS
            || !safe_member_name(name)
            || name == CHECKSUMS
            || hex::decode_to_slice(hex, &mut digest).is_err()
            || expected.insert(name.to_owned(), digest).is_some()
        {
            return Err(invalid.into());
        }
    }
    if expected.len() < 2 || !expected.contains_key(manifest) {
        return Err(invalid.into());
    }
    Ok(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, path::PathBuf};
    use zip::{write::SimpleFileOptions, ZipWriter};

    const FIRST: &str = "001 - 课程/第一节.srt";
    const SECOND: &str = "002 - 访谈/第二节.mp4";
    const CSV: &[u8] = b"\xef\xbb\xbf\"name\",\"SHA-256\"\r\n";

    fn write_archive(directory: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
        let path = directory.join(name);
        let mut archive = ZipWriter::new(File::create(&path).unwrap());
        for &(name, content) in files {
            archive
                .start_file(
                    name,
                    SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
                )
                .unwrap();
            archive.write_all(content).unwrap();
        }
        archive.finish().unwrap();
        path
    }

    #[test]
    fn detects_stale_payloads_missing_members_and_unlisted_members_with_valid_zip_crcs() {
        let temp = tempfile::tempdir().unwrap();
        let checksums = [
            (FIRST, &b"subtitle A"[..]),
            (SECOND, &b"downloaded video"[..]),
            (MANIFEST, CSV),
        ]
        .into_iter()
        .map(|(name, bytes)| format!("{}  {name}\n", hex::encode(Sha256::digest(bytes))))
        .collect::<String>();
        let changed = write_archive(
            temp.path(),
            "modified.zip",
            &[
                (FIRST, b"subtitle B"),
                ("extra.txt", b"another file"),
                (MANIFEST, CSV),
                (CHECKSUMS, checksums.as_bytes()),
            ],
        );
        let (_cancel, signal) = watch::channel(false);
        let result = verify(&changed, signal.clone(), |_| {}).unwrap();
        assert_eq!(result.files, 1);
        assert_eq!(result.issue_count, 3);
        assert_eq!(result.issues[0].name, FIRST);
        assert!(result.issues[0].reason.contains("SHA-256"));
        assert_eq!(result.issues[1].name, "extra.txt");
        assert_eq!(result.issues[2].name, SECOND);

        let missing_csv = write_archive(
            temp.path(),
            "missing-list.zip",
            &[(FIRST, b"subtitle A"), (CHECKSUMS, checksums.as_bytes())],
        );
        let result = verify(&missing_csv, signal.clone(), |_| {}).unwrap();
        assert_eq!(result.issue_count, 2);
        assert!(result.issues.iter().any(|issue| issue.name == MANIFEST));

        let missing_checksums = write_archive(
            temp.path(),
            "missing-checksums.zip",
            &[(FIRST, b"subtitle A"), (MANIFEST, CSV)],
        );
        assert!(verify(&missing_checksums, signal.clone(), |_| {})
            .unwrap_err()
            .contains("缺少 SHA-256"));

        let bad_manifest = write_archive(
            temp.path(),
            "bad-list.zip",
            &[
                (FIRST, b"subtitle A"),
                (MANIFEST, CSV),
                (CHECKSUMS, b"bad data"),
            ],
        );
        assert!(verify(&bad_manifest, signal, |_| {})
            .unwrap_err()
            .contains("格式不正确"));
    }

    #[test]
    fn reports_source_warnings_only_for_verified_manifest_and_payloads() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = format!(
            "\u{feff}{PATH_COLUMN},{FRAGMENT_WARNING_COLUMN},{CHECKSUM_COLUMN}\r\n\
             {FIRST},{FRAGMENT_WARNING_TEXT},\r\n\
             {SECOND},{FRAGMENT_WARNING_TEXT},\r\n\
             {SECOND},{FRAGMENT_WARNING_TEXT},\r\n\
             not-in-archive.mp4,{FRAGMENT_WARNING_TEXT},\r\n"
        );
        let checksums = [
            (FIRST, &b"original subtitles"[..]),
            (SECOND, &b"downloaded video"[..]),
            (MANIFEST, manifest.as_bytes()),
        ]
        .into_iter()
        .map(|(name, bytes)| format!("{}  {name}\n", hex::encode(Sha256::digest(bytes))))
        .collect::<String>();
        let changed = write_archive(
            temp.path(),
            "damaged-video-entry.zip",
            &[
                (FIRST, b"changed subtitles"),
                (SECOND, b"downloaded video"),
                (MANIFEST, manifest.as_bytes()),
                (CHECKSUMS, checksums.as_bytes()),
            ],
        );
        let (_cancel, signal) = watch::channel(false);
        let checked = verify(&changed, signal.clone(), |_| {}).unwrap();
        assert_eq!(checked.issue_count, 1);
        assert_eq!(checked.issues[0].name, FIRST);
        assert_eq!(checked.source_warning_files, Some(1));
        assert!(checked.attachment_coverage.is_none());

        let altered_manifest = manifest.replace("not-in-archive.mp4", "other-path.mp4");
        let changed = write_archive(
            temp.path(),
            "damaged-manifest.zip",
            &[
                (FIRST, b"original subtitles"),
                (SECOND, b"downloaded video"),
                (MANIFEST, altered_manifest.as_bytes()),
                (CHECKSUMS, checksums.as_bytes()),
            ],
        );
        let checked = verify(&changed, signal, |_| {}).unwrap();
        assert_eq!(checked.issue_count, 1);
        assert_eq!(checked.issues[0].name, MANIFEST);
        assert_eq!(checked.source_warning_files, None);
    }

    #[test]
    fn suppresses_attachment_summary_when_the_manifest_and_verified_files_do_not_agree() {
        let temp = tempfile::tempdir().unwrap();
        let (_cancel, signal) = watch::channel(false);
        let audio = "001 - 课程/第一节.mp4";
        let first = format!("{FIRST},字幕文件（fr）,字幕文件（de）\r\n");
        let same_group = format!("{audio},字幕文件（fr）,字幕文件（de）\r\n");
        let conflict = format!("{audio},字幕文件（fr）,封面文件\r\n");
        for (index, (extra_rows, valid, damaged)) in [
            (same_group.clone(), true, false),
            (String::new(), false, false),
            (format!("{same_group}{first}"), false, false),
            (conflict, false, false),
            (same_group, false, true),
        ]
        .into_iter()
        .enumerate()
        {
            let manifest = format!(
                "\u{feff}{PATH_COLUMN},{RECOVERED_ATTACHMENT_COLUMN},{UNRESOLVED_ATTACHMENT_COLUMN}\r\n\
                 {first}{extra_rows}{SECOND},,简介\r\n"
            );
            let files = [
                (FIRST, &b"original subtitles"[..]),
                (audio, &b"original video"[..]),
                (SECOND, &b"another video"[..]),
                (MANIFEST, manifest.as_bytes()),
            ];
            let checksums = files
                .iter()
                .map(|(name, bytes)| format!("{}  {name}\n", hex::encode(Sha256::digest(bytes))))
                .collect::<String>();
            let mut entries = files.to_vec();
            if damaged {
                entries[0].1 = b"changed subtitles";
            }
            entries.push((CHECKSUMS, checksums.as_bytes()));
            let path = write_archive(temp.path(), &format!("delivery-{index}.zip"), &entries);
            let checked = verify(&path, signal.clone(), |_| {}).unwrap();
            assert_eq!(checked.issue_count, usize::from(damaged));
            assert_eq!(checked.attachment_coverage.is_some(), valid);
            if let Some(coverage) = checked.attachment_coverage {
                assert_eq!(coverage.recovered_tasks, 1);
                assert_eq!(coverage.unresolved_tasks, 2);
                assert_eq!(coverage.unresolved[0].missing, "字幕文件（de）");
                assert_eq!(coverage.unresolved[1].missing, "简介");
            }
        }
    }

    #[test]
    fn legacy_zip_read_checks_crc_and_respects_cancellation() {
        let temp = tempfile::tempdir().unwrap();
        let payload = b"A legacy subtitle as originally archived";
        let path = write_archive(
            temp.path(),
            "legacy.zip",
            &[(FIRST, payload), (MANIFEST, b"old CSV\r\n")],
        );
        let (sender, signal) = watch::channel(false);
        let original = fs::read(&path).unwrap();
        let result = verify(&path, signal.clone(), |_| {}).unwrap();
        assert!(matches!(result.method, Method::Crc32));
        assert_eq!((result.files, result.issue_count), (2, 0));
        assert!(verify(&path, signal, |_| {
            sender.send_replace(true);
        })
        .unwrap_err()
        .contains("已停止"));
        assert_eq!(fs::read(&path).unwrap(), original);

        let offset = original
            .windows(payload.len())
            .position(|part| part == payload)
            .unwrap();
        let mut damaged = original;
        damaged[offset] = b'B';
        fs::write(&path, &damaged).unwrap();
        let (_sender, signal) = watch::channel(false);
        let result = verify(&path, signal, |_| {}).unwrap();
        assert_eq!(result.issue_count, 1);
        assert_eq!(result.issues[0].name, FIRST);
        assert_eq!(fs::read(path).unwrap(), damaged);
    }
}
