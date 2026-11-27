use crate::{
    engine::{bilibili_creator_id, format_label, safe_component_limited},
    model::{valid_iso_date, web_url, MediaItem, MAX_SAFE_JSON_INTEGER},
    output_inventory::source_page,
    portable_file,
    task_file::{media_csv, PlanFormat},
};
use serde::{Deserialize, Serialize};
use url::Url;

const MAX_ITEMS: usize = 10_000;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Export {
    title: String,
    source_url: String,
    author: Option<String>,
    description: Option<String>,
    total: Option<u32>,
    items: Vec<MediaItem>,
    include_links: bool,
    pub format: PlanFormat,
}

#[derive(Serialize)]
struct Catalog<'a> {
    #[serde(rename = "_type")]
    kind: &'static str,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    webpage_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uploader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playlist_count: Option<u32>,
    entries: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    title: String,
    playlist_index: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    webpage_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playlist_webpage_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uploader: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    creator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upload_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    view_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    like_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_count: Option<u64>,
}

impl Export {
    pub(crate) fn encode(mut self) -> Result<(String, usize, Vec<u8>), String> {
        if self.items.is_empty() || self.items.len() > MAX_ITEMS {
            return Err(format!("一次可导出 1 到 {MAX_ITEMS} 项作品。"));
        }
        self.items.sort_by_key(|item| item.source_index);
        let mut previous = 0;
        for item in &self.items {
            previous = item
                .source_index
                .filter(|index| *index > previous)
                .ok_or("作品清单的编号重复或缺失，请重新解析列表。")?;
        }
        let title = format_label(&self.title, 300).unwrap_or_else(|| "作品清单".into());
        let name = safe_component_limited(&title, 120);
        let source = |url: &str, playlist: bool| {
            let (host, _) = source_page(url).unwrap_or_default();
            let link = self
                .include_links
                .then(|| shareable_link(url, playlist))
                .flatten();
            (host, link)
        };
        let (extension, bytes) = match self.format {
            PlanFormat::Csv => {
                for item in &mut self.items {
                    item.playlist_title = Some(title.clone());
                }
                ("csv", media_csv(&self.items, |url| source(url, false))?)
            }
            PlanFormat::Json => {
                let (_, playlist_url) = source(&self.source_url, true);
                let entries = self
                    .items
                    .iter()
                    .map(|item| {
                        let uses_playlist = item.playlist_index.is_some();
                        let (_, link) = source(&item.url, uses_playlist);
                        let (entry_page, playlist_page) = if uses_playlist {
                            (None, link)
                        } else {
                            (link, None)
                        };
                        let label =
                            |text: Option<&str>| text.and_then(|value| format_label(value, 240));
                        let count = |value: Option<u64>| {
                            value.filter(|number| *number <= MAX_SAFE_JSON_INTEGER)
                        };
                        Entry {
                            title: format_label(&item.title, 300)
                                .unwrap_or_else(|| "未命名作品".into()),
                            playlist_index: item.source_index.expect("catalog index validated"),
                            id: item.media_id.as_deref().and_then(saved_media_id),
                            webpage_url: entry_page,
                            playlist_webpage_url: playlist_page,
                            uploader: label(item.author.as_deref()),
                            creator: label(item.creator.as_deref()),
                            upload_date: item
                                .published_on
                                .as_deref()
                                .filter(|date| valid_iso_date(date))
                                .map(|date| date.replace('-', "")),
                            duration: item
                                .duration
                                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0),
                            license: label(item.license.as_deref()),
                            view_count: count(item.view_count),
                            like_count: count(item.like_count),
                            comment_count: count(item.comment_count),
                        }
                    })
                    .collect();
                let catalog = Catalog {
                    kind: "playlist",
                    title: &title,
                    webpage_url: playlist_url,
                    uploader: self
                        .author
                        .as_deref()
                        .and_then(|author| format_label(author, 240)),
                    description: self
                        .description
                        .map(|text| text.trim().chars().take(8000).collect())
                        .filter(|text: &String| !text.is_empty()),
                    playlist_count: self.total,
                    entries,
                };
                let mut bytes = serde_json::to_vec_pretty(&catalog)
                    .map_err(|error| format!("无法生成作品清单。{error}"))?;
                bytes.push(b'\n');
                ("info.json", bytes)
            }
        };
        portable_file::check_size(bytes.len() as u64, "作品清单", MAX_BYTES)?;
        Ok((format!("{name}.{extension}"), self.items.len(), bytes))
    }
}

pub(crate) fn saved_media_id(value: &str) -> Option<String> {
    let value = value.trim();
    ((1..=240).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')))
    .then(|| value.to_owned())
}

pub(crate) fn shareable_link(value: &str, playlist: bool) -> Option<String> {
    web_url(value)
        .and_then(|url| public_locator(url, playlist))
        .or_else(|| source_page(value).and_then(|(_, link)| link))
        .filter(|value| value.len() <= 4096)
}

fn public_locator(url: Url, playlist: bool) -> Option<String> {
    if url.port().is_some() {
        return None;
    }
    if playlist
        && matches!(
            url.host_str(),
            Some("youtube.com" | "www.youtube.com" | "m.youtube.com")
        )
        && matches!(url.path(), "/playlist" | "/watch")
    {
        let mut fields = url.query_pairs().filter(|(key, _)| key == "list");
        let (_, id) = fields.next()?;
        return (fields.next().is_none()
            && (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
        .then(|| format!("https://www.youtube.com/playlist?list={id}"));
    }
    if playlist {
        if let Some(id) = bilibili_creator_id(&url) {
            let target = format!("https://space.bilibili.com/{id}/video");
            let mut orders = url.query_pairs().filter(|(key, _)| key == "order");
            return if let Some((_, order)) = orders.next() {
                (orders.next().is_none() && matches!(order.as_ref(), "pubdate" | "click" | "stow"))
                    .then(|| format!("{target}?order={order}"))
            } else {
                Some(target)
            };
        }
    }
    if !playlist
        && matches!(
            url.host_str(),
            Some("www.bilibili.com" | "bilibili.com" | "m.bilibili.com")
        )
    {
        let id = url.path().strip_prefix("/video/")?.trim_end_matches('/');
        let bvid = id.strip_prefix("BV").is_some_and(|id| {
            id.len() == 10 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
        let aid = id.strip_prefix("av").is_some_and(|id| {
            (1..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit())
        });
        if bvid || aid {
            let mut parts = url.query_pairs().filter(|(key, _)| key == "p");
            let target = format!("https://www.bilibili.com/video/{id}");
            return if let Some((_, part)) = parts.next() {
                let part = part.parse::<u32>().ok().filter(|part| *part > 0)?;
                parts.next().is_none().then(|| format!("{target}?p={part}"))
            } else {
                Some(target)
            };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn item(title: &str, url: &str, ordinal: u32) -> MediaItem {
        serde_json::from_value(json!({
            "title": title,
            "url": url,
            "source": "哔哩哔哩",
            "sourceIndex": ordinal,
            "author": "视频作者",
            "publishedOn": "2026-11-22",
            "heights": [],
            "subtitles": [],
            "isFlat": true,
            "likeCount": 7,
        }))
        .unwrap()
    }

    fn export(format: PlanFormat, include_links: bool) -> Export {
        let playlist = "https://www.youtube.com/watch?v=5eON_8rgKzk&list=PLfixture&token=hidden";
        let mut embedded = item("内嵌作品", playlist, 7);
        embedded.playlist_index = Some(7);
        Export {
            title: "归档课程".into(),
            source_url: playlist.into(),
            author: Some("列表作者".into()),
            description: Some("课程介绍".into()),
            total: Some(33),
            items: vec![
                item("媒体链接", "https://example.test/clip.mp4?token=hidden", 14),
                item(
                    "=SUM(1,2)",
                    "https://www.bilibili.com/video/BV1bK411W797?p=2&token=hidden",
                    2,
                ),
                embedded,
            ],
            include_links,
            format,
        }
    }

    #[test]
    fn catalog_json_preserves_public_locators_and_reimports_via_source_info() {
        let (name, count, bytes) = export(PlanFormat::Json, true).encode().unwrap();
        assert_eq!(name, "归档课程.info.json");
        assert_eq!(count, 3);
        assert!(!String::from_utf8_lossy(&bytes).contains("hidden"));
        let catalog: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            catalog["webpage_url"],
            "https://www.youtube.com/playlist?list=PLfixture"
        );
        assert_eq!(catalog["playlist_count"], 33);
        assert_eq!(catalog["uploader"], "列表作者");
        assert_eq!(catalog["description"], "课程介绍");
        assert_eq!(
            catalog["entries"][0]["webpage_url"],
            "https://www.bilibili.com/video/BV1bK411W797?p=2"
        );
        assert_eq!(catalog["entries"][0]["playlist_index"], 2);
        assert_eq!(catalog["entries"][0]["upload_date"], "20261122");
        assert_eq!(catalog["entries"][0]["like_count"], 7);
        assert_eq!(
            catalog["entries"][1]["playlist_webpage_url"],
            catalog["webpage_url"]
        );
        assert!(catalog["entries"][1]["webpage_url"].is_null());
        assert!(catalog["entries"][2]["webpage_url"].is_null());

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(name);
        portable_file::write_json(&path, &bytes, "作品清单").unwrap();
        let imported = crate::batch_import::source_info::recover(&[path]).unwrap();
        let imported = serde_json::to_value(imported).unwrap();
        assert_eq!(imported["links"].as_array().unwrap().len(), 2);
        assert_eq!(imported["links"][0]["collection"], true);
        assert_eq!(imported["links"][1]["position"], 2);
        let saved = imported["savedPlaylists"][0]["entries"].as_array().unwrap();
        assert_eq!(
            saved
                .iter()
                .map(|entry| entry["position"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [2, 7, 14]
        );
        assert!(saved[1]["url"].is_null());
    }

    #[test]
    fn catalog_csv_is_safe_in_spreadsheets_and_can_omit_every_link() {
        let (_, _, bytes) = export(PlanFormat::Csv, false).encode().unwrap();
        let mut data = csv::Reader::from_reader(bytes.as_slice());
        let header = data.headers().unwrap().clone();
        let field = |name| header.iter().position(|label| label == name).unwrap();
        let rows = data.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(&rows[0][field("标题")], "'=SUM(1,2)");
        assert_eq!(&rows[0][field("选集编号")], "2");
        assert_eq!(&rows[1][field("选集编号")], "7");
        assert_eq!(&rows[2][field("选集编号")], "14");
        assert!(rows.iter().all(|row| row[field("来源链接")].is_empty()));
        let mut invalid = export(PlanFormat::Csv, true);
        invalid.items[0].source_index = invalid.items[1].source_index;
        assert!(invalid.encode().unwrap_err().contains("编号重复"));
    }
}
