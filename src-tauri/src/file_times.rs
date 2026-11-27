use crate::model::{iso_date_from_timestamp, valid_iso_date, MediaItem};
use chrono::{Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Policy {
    Published,
    Server,
}

pub(crate) const REPORT_PREFIX: &str = "QD_PUBLICATION ";
pub(crate) const PRINT_METADATA: &str = concat!(
    "video:QD_PUBLICATION ",
    "%(.{extractor_key,upload_date,release_date,timestamp,release_timestamp})j",
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PublicationIssue {
    Unavailable,
    CouldNotSet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationTime {
    pub modified_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<PublicationIssue>,
}

impl PublicationTime {
    pub(crate) fn apply_to_files(
        seconds: Option<i64>,
        files: Result<Vec<PathBuf>, String>,
    ) -> Self {
        let Some(timestamp) = seconds.and_then(system_time) else {
            return Self {
                modified_at: None,
                issue: Some(PublicationIssue::Unavailable),
            };
        };
        let mut failed = files.is_err();
        for path in files.into_iter().flatten().filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| !name.starts_with('.'))
                && !path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| matches!(ext, "part" | "tmp" | "ytdl"))
        }) {
            failed |= set_modified(&path, timestamp, false).is_err();
        }
        Self {
            modified_at: seconds,
            issue: failed.then_some(PublicationIssue::CouldNotSet),
        }
    }

    pub(crate) fn apply_to_directories(&mut self, root: &Path, chapters: bool) {
        let Some(timestamp) = self.modified_at.and_then(system_time) else {
            return;
        };
        let mut failed = set_modified(root, timestamp, true).is_err();
        if chapters {
            match crate::output_inventory::chapter_output_directory(root) {
                Ok(Some(path)) => failed |= set_modified(&path, timestamp, true).is_err(),
                Ok(None) => {}
                Err(_) => failed = true,
            }
        }
        if failed {
            self.issue = Some(PublicationIssue::CouldNotSet);
        }
    }
}

pub(crate) fn publication_seconds(document: Option<&Value>, item: &MediaItem) -> Option<i64> {
    let metadata = document.unwrap_or(&Value::Null);
    // Generic extractors may use the HTTP Last-Modified value as the upload date.
    let generic = metadata["extractor_key"]
        .as_str()
        .is_some_and(|key| matches!(key, "Generic" | "HTML5MediaEmbed"));
    const DATES: &[&str] = &["upload_date", "release_date"];
    const TIMESTAMPS: &[&str] = &["timestamp", "release_timestamp"];
    const RELEASE_TIMESTAMP: &[&str] = &["release_timestamp"];
    let saved_date = item
        .published_on
        .as_deref()
        .filter(|date| valid_iso_date(date));
    let listed_date = saved_date.filter(|_| item.source_index.or(item.playlist_index).is_some());
    let reported = crate::engine::source_publication_date(metadata, DATES, TIMESTAMPS);
    let agrees_with_list = listed_date.is_some_and(|date| reported.as_deref() == Some(date));
    let (date, times) = if !generic || agrees_with_list {
        (
            reported.or_else(|| saved_date.map(str::to_owned)),
            TIMESTAMPS,
        )
    } else {
        let released =
            crate::engine::source_publication_date(metadata, &["release_date"], RELEASE_TIMESTAMP);
        (
            released.or_else(|| listed_date.map(str::to_owned)),
            RELEASE_TIMESTAMP,
        )
    };
    let date = date?;
    if let Some(exact) = times
        .iter()
        .filter_map(|&field| metadata[field].as_f64())
        .find(|&seconds| iso_date_from_timestamp(seconds).as_deref() == Some(date.as_str()))
    {
        return Some(exact.floor() as i64);
    }
    let local_noon = NaiveDate::parse_from_str(&date, "%Y-%m-%d")
        .ok()?
        .and_hms_opt(12, 0, 0)?;
    Some(
        Local
            .from_local_datetime(&local_noon)
            .earliest()
            .unwrap_or_else(|| local_noon.and_utc().with_timezone(&Local))
            .timestamp(),
    )
}

pub(crate) fn inherit_modified(source: &Path, draft: &fs::File) {
    if let Ok(time) = fs::metadata(source).and_then(|info| info.modified()) {
        // Source-mtime propagation is best effort on filesystems with limited time resolution.
        let _ = draft.set_modified(time);
    }
}

pub(crate) fn seconds_since_epoch(time: SystemTime) -> Option<i64> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(delta) => i64::try_from(delta.as_secs()).ok(),
        Err(error) => {
            let delta = error.duration();
            let seconds = i64::try_from(delta.as_secs()).ok()?;
            i64::checked_neg(seconds)?.checked_sub(i64::from(delta.subsec_nanos() > 0))
        }
    }
}

fn system_time(seconds: i64) -> Option<SystemTime> {
    let magnitude = Duration::from_secs(seconds.unsigned_abs());
    if seconds >= 0 {
        UNIX_EPOCH.checked_add(magnitude)
    } else {
        UNIX_EPOCH.checked_sub(magnitude)
    }
}

fn set_modified(path: &Path, time: SystemTime, directory: bool) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTES_ACCESS: u32 = 0x80 | 0x100;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.access_mode(FILE_ATTRIBUTES_ACCESS).custom_flags(
            FILE_FLAG_OPEN_REPARSE_POINT
                | if directory {
                    FILE_FLAG_BACKUP_SEMANTICS
                } else {
                    0
                },
        );
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unexpected reparse point",
            ));
        }
    }
    let kind = metadata.file_type();
    if (directory && !kind.is_dir()) || (!directory && !kind.is_file()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unexpected output type",
        ));
    }
    file.set_modified(time)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn uses_precise_published_metadata_and_rejects_inferred_server_dates() {
        let mut item: MediaItem = serde_json::from_value(json!({
            "url": "https://example.test/video", "title": "Media", "source": "Test",
            "heights": [], "subtitles": [], "isFlat": false, "publishedOn": "2024-05-20",
        }))
        .unwrap();
        let native =
            json!({"extractor_key": "Youtube", "upload_date": "20240520", "timestamp": 1716192000});
        assert_eq!(publication_seconds(Some(&native), &item), Some(1716192000));
        let generic =
            json!({"extractor_key": "Generic", "upload_date": "20240520", "timestamp": 1716192000});
        assert_eq!(publication_seconds(Some(&generic), &item), None);
        item.source_index = Some(1);
        assert_eq!(publication_seconds(Some(&generic), &item), Some(1716192000));
        let later_header = json!({"extractor_key": "HTML5MediaEmbed", "upload_date": "20260101", "timestamp": 1767225600});
        let local_noon = Local
            .with_ymd_and_hms(2024, 5, 20, 12, 0, 0)
            .single()
            .unwrap()
            .timestamp();
        assert_eq!(
            publication_seconds(Some(&later_header), &item),
            Some(local_noon)
        );
    }

    #[cfg(unix)]
    #[test]
    fn metadata_writes_skip_partial_files_and_refuse_links() {
        let root = tempfile::tempdir().unwrap();
        let media = root.path().join("clip.mp4");
        let partial = root.path().join("pending.part");
        let linked = root.path().join("link.mp4");
        for path in [&media, &partial] {
            fs::write(path, b"test content").unwrap();
        }
        std::os::unix::fs::symlink(&partial, &linked).unwrap();
        let before = fs::metadata(&partial).unwrap().modified().unwrap();
        let report = PublicationTime::apply_to_files(
            Some(1716192000),
            Ok(vec![media.clone(), partial.clone(), linked]),
        );
        assert_eq!(report.issue, Some(PublicationIssue::CouldNotSet));
        assert_eq!(
            seconds_since_epoch(fs::metadata(&media).unwrap().modified().unwrap()),
            Some(1716192000)
        );
        assert_eq!(fs::read(media).unwrap(), b"test content");
        assert_eq!(fs::metadata(partial).unwrap().modified().unwrap(), before);
    }
}
