use crate::{engine, model::web_url};
use serde::{
    de::{IgnoredAny, MapAccess, Visitor},
    Deserializer, Serialize,
};
use serde_json::{Map, Value};
use std::{fmt, fs, io::Read, path::Path};

pub(super) const DESCRIPTION_BYTES: usize = 256 * 1024;
pub(super) const SOURCE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceInformation {
    title: Option<String>,
    author: Option<String>,
    published_on: Option<String>,
    license: Option<String>,
    website: Option<String>,
    url: Option<String>,
    description: Option<String>,
    description_truncated: bool,
}

struct SourceFields;

impl<'de> Visitor<'de> for SourceFields {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a yt-dlp metadata object")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut input: M) -> Result<Self::Value, M::Error> {
        let mut fields = Map::new();
        while let Some(key) = input.next_key::<String>()? {
            match key.as_str() {
                "title" | "creator" | "uploader" | "channel" | "upload_date" | "release_date"
                | "timestamp" | "release_timestamp" | "license" | "webpage_url" | "description" => {
                    fields.insert(key, input.next_value()?);
                }
                _ => {
                    input.next_value::<IgnoredAny>()?;
                }
            }
        }
        Ok(Value::Object(fields))
    }
}

pub(crate) fn source_page(value: &str) -> Option<(String, Option<String>)> {
    let mut url = web_url(value)?;
    let website = url.host_str()?.to_owned();
    url.set_fragment(None);
    let link = if url.query().is_none() {
        Some(url.into())
    } else if matches!(
        website.as_str(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com"
    ) && url.path() == "/watch"
        && url.port().is_none()
    {
        // Keep the public video ID, omitting unrelated parameters from the citation.
        let mut video_ids = url.query_pairs().filter(|(key, _)| key == "v");
        video_ids.next().and_then(|(_, id)| {
            (video_ids.next().is_none()
                && id.len() == 11
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')))
            .then(|| format!("https://www.youtube.com/watch?v={id}"))
        })
    } else {
        None
    };
    Some((website, link))
}

pub(super) fn preview(path: &Path) -> Result<SourceInformation, String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take((SOURCE_BYTES + 1) as u64).read_to_end(&mut bytes))
        .map_err(|_| "无法读取来源信息，请刷新成品清单。")?;
    preview_bytes(&bytes)
}

pub(super) fn preview_bytes(bytes: &[u8]) -> Result<SourceInformation, String> {
    if bytes.len() > SOURCE_BYTES {
        return Err(
            "来源资料预览超过 16 MiB。可以查看已保存评论，或从成品清单定位完整文件。".into(),
        );
    }
    let mut parser = serde_json::Deserializer::from_slice(
        bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes),
    );
    let document = parser
        .deserialize_map(SourceFields)
        .and_then(|document| parser.end().map(|()| document))
        .map_err(|_| "无法读取来源信息。JSON 格式无效，可返回清单定位文件。")?;
    let field = |key: &str| document[key].as_str();
    let label =
        |key: &str, limit: usize| field(key).and_then(|text| engine::format_label(text, limit));
    let page = field("webpage_url")
        .filter(|url| url.len() <= 4096)
        .and_then(source_page);
    let (website, url) = page.map_or((None, None), |(website, url)| (Some(website), url));
    let description = field("description")
        .map(str::trim)
        .filter(|text| !text.is_empty());
    let description_truncated = description.is_some_and(|text| text.len() > DESCRIPTION_BYTES);
    Ok(SourceInformation {
        title: label("title", 300),
        author: label("creator", 240)
            .or_else(|| label("uploader", 240))
            .or_else(|| label("channel", 240)),
        published_on: engine::media_published_on(&document),
        license: label("license", 240),
        website,
        url,
        description: description
            .map(|text| text[..text.floor_char_boundary(DESCRIPTION_BYTES)].into()),
        description_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    #[test]
    fn source_preview_projects_saved_information_and_omits_request_details() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(
            file.path(),
            json!({
                "title": "双语采访",
                "creator": null,
                "uploader": "编辑部",
                "channel": "素材频道",
                "upload_date": "20261029",
                "release_date": "20261030",
                "license": " CC BY 4.0 ",
                "description": "采访简介\n<strong>纯文本</strong>",
                "webpage_url": "https://www.youtube.com/watch?v=5eON_8rgKzk&token=url-token#fragment",
                "original_url": "https://example.test/user-link",
                "http_headers": {"Cookie": "never-copy-cookie"},
                "formats": [{"url": "https://cdn.example.test/signed-download"}],
                "comments": [{"author": "outside-preview", "text": "raw-comment"}],
                "filename": "/local/never-copy.mp4",
            })
            .to_string(),
        )
        .unwrap();
        let value = serde_json::to_value(preview(file.path()).unwrap()).unwrap();
        assert_eq!(
            value,
            json!({
                "title": "双语采访",
                "author": "编辑部",
                "publishedOn": "2026-10-29",
                "license": "CC BY 4.0",
                "website": "www.youtube.com",
                "url": "https://www.youtube.com/watch?v=5eON_8rgKzk",
                "description": "采访简介\n<strong>纯文本</strong>",
                "descriptionTruncated": false
            })
        );
        for page in [
            "https://example.test/landing?authorization=secret",
            "https://www.youtube.com/watch?v=5eON_8rgKzk&v=duplicate",
            "https://www.youtube.com/watch?arbitrary=secret",
        ] {
            assert!(source_page(page).is_some_and(|(_, link)| link.is_none()));
        }
        for page in ["file:///hidden", "https://user:secret@example.test/"] {
            assert!(source_page(page).is_none());
        }
    }

    #[test]
    fn source_preview_handles_preexisting_and_large_files_without_lossy_text() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let description = format!("{}字尾", "a".repeat(DESCRIPTION_BYTES - 1));
        file.write_all(b"\xef\xbb\xbf").unwrap();
        write!(
            file,
            "{}",
            json!({
                "title": 7,
                "channel": "旧频道",
                "upload_date": "20260230",
                "release_timestamp": 1716192000,
                "description": description,
            })
        )
        .unwrap();
        let info = preview(file.path()).unwrap();
        assert!(info.title.is_none());
        assert_eq!(info.author.as_deref(), Some("旧频道"));
        assert_eq!(info.published_on.as_deref(), Some("2024-05-20"));
        assert!(info.description_truncated);
        assert_eq!(info.description.unwrap().len(), DESCRIPTION_BYTES - 1);
        file.as_file_mut()
            .set_len((SOURCE_BYTES + 1) as u64)
            .unwrap();
        assert!(preview(file.path()).err().unwrap().contains("16 MiB"));
        fs::write(file.path(), b"{} {}").unwrap();
        assert!(preview(file.path())
            .err()
            .unwrap()
            .contains("JSON 格式无效"));
    }
}
