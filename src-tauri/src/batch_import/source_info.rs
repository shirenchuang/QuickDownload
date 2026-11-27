use super::{file_name, remote_url};
use crate::{
    engine, playlist::valid_saved_position, playlist_catalog::saved_media_id, portable_file,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::PathBuf};

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_FILES: usize = 200;
const MAX_LINKS: usize = 1_000;
const MAX_SAVED_ENTRIES: usize = 10_000;

#[derive(Deserialize)]
struct Info {
    #[serde(rename = "_type")]
    kind: Option<String>,
    title: Option<String>,
    webpage_url: Option<String>,
    original_url: Option<String>,
    url: Option<String>,
    ie_key: Option<String>,
    playlist_index: Option<u32>,
    playlist_webpage_url: Option<String>,
    entries: Option<Vec<Option<Info>>>,
    requested_entries: Option<serde_json::Value>,
    id: Option<serde_json::Value>,
}

impl Info {
    fn is_collection(&self) -> bool {
        self.entries.is_some() || matches!(self.kind.as_deref(), Some("playlist" | "multi_video"))
    }

    fn page_urls(&self) -> impl Iterator<Item = String> + '_ {
        [self.webpage_url.as_deref(), self.original_url.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(source_url)
            .chain(self.flat_url())
            .chain(self.playlist_page())
    }

    fn playlist_page(&self) -> Option<String> {
        self.playlist_webpage_url.as_deref().and_then(source_url)
    }

    fn flat_url(&self) -> Option<String> {
        if !matches!(self.kind.as_deref(), Some("url" | "url_transparent")) {
            return None;
        }
        let value = self.url.as_deref()?;
        source_url(value).or_else(|| {
            (self.ie_key.as_deref() == Some("Youtube")
                && value.len() == 11
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
            .then(|| format!("https://www.youtube.com/watch?v={value}"))
        })
    }
}

fn source_url(value: &str) -> Option<String> {
    (value.len() <= 4096)
        .then(|| remote_url(value.trim()))
        .flatten()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecoveredLink {
    url: String,
    title: Option<String>,
    file_name: String,
    collection: bool,
    position: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileWarning {
    file_name: String,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SavedPlaylist {
    url: String,
    title: String,
    file_name: String,
    entries: Vec<SavedEntry>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedEntry {
    pub position: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_id: Option<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceInfoImport {
    links: Vec<RecoveredLink>,
    warnings: Vec<FileWarning>,
    file_count: usize,
    duplicates: usize,
    ignored: usize,
    overflow: usize,
    limit: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    saved_playlists: Vec<SavedPlaylist>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    saved_selection_limit_reached: bool,
}

#[derive(Default)]
struct Recovered {
    seen: HashSet<String>,
    preview: SourceInfoImport,
    saved_entries: usize,
}

impl Recovered {
    fn remember_playlist(&mut self, info: &Info, file: &str, url: String, parents: &[String]) {
        let Some(entries) = &info.entries else { return };
        let requested = info
            .requested_entries
            .as_ref()
            .and_then(serde_json::Value::as_array)
            .filter(|requested| requested.len() == entries.len());
        let mut positions = HashSet::new();
        let mut saved = Vec::new();
        for (offset, entry) in entries.iter().enumerate() {
            let Some(entry) = entry.as_ref().filter(|entry| !entry.is_collection()) else {
                continue;
            };
            let Some(position) = entry
                .playlist_index
                .or_else(|| requested.and_then(|rows| u32::try_from(rows[offset].as_u64()?).ok()))
                .filter(|position| valid_saved_position(*position))
            else {
                continue;
            };
            if !positions.insert(position) {
                continue;
            }
            let title = entry
                .title
                .as_deref()
                .and_then(|title| engine::format_label(title, 300));
            let playlist = entry.playlist_page();
            let link = entry
                .page_urls()
                .find(|value| !parents.contains(value) && Some(value) != playlist.as_ref());
            let media_id = entry
                .id
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .and_then(saved_media_id);
            saved.push(SavedEntry {
                position,
                title,
                url: link,
                media_id,
            });
            if self.saved_entries + saved.len() > MAX_SAVED_ENTRIES {
                self.preview.saved_selection_limit_reached = true;
                return;
            }
        }
        if saved.is_empty() {
            return;
        }
        self.saved_entries += saved.len();
        self.preview.saved_playlists.push(SavedPlaylist {
            url,
            file_name: file.into(),
            entries: saved,
            title: info
                .title
                .as_deref()
                .and_then(|title| engine::format_label(title, 300))
                .unwrap_or_else(|| "已保存的选集".into()),
        });
    }

    fn insert(&mut self, info: &Info, file: &str, url: String, position: Option<u32>) {
        if self.preview.links.len() == MAX_LINKS && !self.seen.contains(&url) {
            self.preview.overflow += 1;
        } else if self.seen.insert(url.clone()) {
            let collection =
                info.is_collection() || info.playlist_page().as_deref() == Some(url.as_str());
            self.preview.links.push(RecoveredLink {
                title: info
                    .title
                    .as_deref()
                    .and_then(|title| engine::format_label(title, 300)),
                url,
                file_name: file.into(),
                collection,
                position,
            });
        } else {
            self.preview.duplicates += 1;
        }
    }

    // A collection page can be used to look up entries without their own saved URLs.
    fn visit(
        &mut self,
        info: &Info,
        file: &str,
        parents: &mut Vec<String>,
        ordinal: Option<u32>,
    ) -> bool {
        let page = || info.page_urls().filter(|url| !parents.contains(url));
        if !info.is_collection() {
            let playlist = info.playlist_page();
            let own = page()
                .find(|url| Some(url) != playlist.as_ref())
                .or_else(|| page().next());
            if let Some(url) = own {
                self.insert(
                    info,
                    file,
                    url,
                    info.playlist_index.filter(|index| *index > 0).or(ordinal),
                );
                return true;
            }
            self.preview.ignored += 1;
            return false;
        }
        let own = page().next();
        let inherited = parents.len();
        parents.extend(info.page_urls());
        let mut available = own.is_some();
        if let Some(url) = own {
            self.remember_playlist(info, file, url.clone(), parents);
            self.insert(info, file, url, None);
        }
        if let Some(entries) = &info.entries {
            for (index, entry) in entries.iter().enumerate() {
                if let Some(entry) = entry {
                    let position = u32::try_from(index + 1).ok();
                    available |= self.visit(entry, file, parents, position);
                } else {
                    self.preview.ignored += 1;
                }
            }
        }
        parents.truncate(inherited);
        available
    }
}

pub(crate) fn recover(paths: &[PathBuf]) -> Result<SourceInfoImport, String> {
    if !(1..=MAX_FILES).contains(&paths.len()) {
        return Err(format!("一次可选择 1 到 {MAX_FILES} 个来源信息文件"));
    }
    let mut recovered = Recovered::default();
    recovered.preview.file_count = paths.len();
    recovered.preview.limit = engine::INPUT_LIMIT;
    for path in paths {
        let name = file_name(path);
        let info = portable_file::read_json(path, "来源信息文件", MAX_BYTES).and_then(|bytes| {
            serde_json::from_slice::<Info>(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                .map_err(|_| "无法读取 yt-dlp 来源信息 JSON。".into())
        });
        let warning = match info {
            Ok(info) if recovered.visit(&info, &name, &mut Vec::new(), None) => continue,
            Ok(_) => "未找到可重新解析的来源链接。".into(),
            Err(error) => error,
        };
        recovered.preview.warnings.push(FileWarning {
            file_name: name,
            message: warning,
        });
    }
    Ok(recovered.preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn restores_order_and_collection_links_from_mixed_source_files() {
        let directory = tempfile::tempdir().unwrap();
        let video = directory.path().join("第一课.info.json");
        let collection = directory.path().join("合集.info.json");
        let malformed = directory.path().join("损坏.info.json");
        fs::write(
            &video,
            serde_json::to_vec(&json!({
                "_type": "video",
                "title": "第一课\n预览",
                "webpage_url": "https://EXAMPLE.com/a",
                "url": "https://cdn.example.com/signed-secret",
                "formats": [{"url":"https://cdn.example.com/stream"}],
                "http_headers": {"Cookie":"session=hidden"},
                "_filename":"/Private/file.mp4"
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(&collection, serde_json::to_vec(&json!({
            "_type": "playlist",
            "title": "源合集",
            "webpage_url": "https://example.com/playlist",
            "original_url": "https://example.com/playlist-alias",
            "entries": [
                {"webpage_url":"https://example.com/a"},
                {"_type":"url","ie_key":"Youtube","url":"5eON_8rgKzk","playlist_index":20},
                {"_type":"playlist","entries":[{"webpage_url":"https://example.com/b"}]},
                {"original_url":"https://example.com/playlist-alias","url":"https://cdn.example.com/update?token=hidden"},
                null,
                {"webpage_url":"https://alice:secret@example.com/credential"}
            ]
        })).unwrap()).unwrap();
        fs::write(&malformed, "{").unwrap();
        let result = recover(&[video, collection, malformed]).unwrap();
        let links = result
            .links
            .iter()
            .map(|link| link.url.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            links,
            [
                "https://example.com/a",
                "https://example.com/playlist",
                "https://www.youtube.com/watch?v=5eON_8rgKzk",
                "https://example.com/b",
            ]
        );
        assert_eq!(result.links[0].title.as_deref(), Some("第一课预览"));
        assert_eq!(result.links[2].position, Some(20));
        assert!(result.links[1].collection);
        assert_eq!(result.file_count, 3);
        assert_eq!(result.duplicates, 1);
        assert_eq!(result.ignored, 3);
        assert_eq!(result.warnings.len(), 1);
        assert_eq!(result.warnings[0].file_name, "损坏.info.json");
        let preview = serde_json::to_string(&result).unwrap();
        for private_value in [
            "cdn.example.com",
            "session=hidden",
            "Private/file.mp4",
            "alice:secret",
        ] {
            assert!(!preview.contains(private_value), "{preview}");
        }
    }

    #[test]
    fn root_playlist_metafile_and_truncated_preview_have_clear_results() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("playlist.info.json");
        fs::write(
            &path,
            r#"{"_type":"playlist","webpage_url":"https://example.com/playlist"}"#,
        )
        .unwrap();
        let result = recover(std::slice::from_ref(&path)).unwrap();
        assert_eq!(result.links.len(), 1);
        assert!(result.links[0].collection);
        fs::write(&path, r#"{"_type":"video","playlist_index":125,"webpage_url":"https://example.com/playlist","playlist_webpage_url":"https://example.com/playlist","url":"https://cdn.example.com/temporary"}"#).unwrap();
        let result = recover(std::slice::from_ref(&path)).unwrap();
        assert!(result.links[0].collection);
        assert_eq!(result.links[0].position, Some(125));
        assert_eq!(result.links[0].url, "https://example.com/playlist");
        let entries = (0..MAX_LINKS + 2)
            .map(|index| json!({"webpage_url":format!("https://example.com/lesson/{index}")}))
            .collect::<Vec<_>>();
        fs::write(
            &path,
            serde_json::to_vec(&json!({"_type":"playlist","entries":entries,"webpage_url":"https://example.com/playlist"})).unwrap(),
        )
        .unwrap();
        let result = recover(&[path]).unwrap();
        assert_eq!(result.links.len(), MAX_LINKS);
        assert!(result.links[0].collection);
        assert_eq!(result.overflow, 3);
        assert_eq!(result.limit, engine::INPUT_LIMIT);
    }
}
