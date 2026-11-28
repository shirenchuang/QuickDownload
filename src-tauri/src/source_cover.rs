use crate::{
    advanced::is_thumbnail_extension,
    model::{web_url, MediaItem},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, path::Path};
use tempfile::{Builder, TempDir};
use tokio::process::Command;

pub(crate) const UNAVAILABLE: &str = "所选来源封面已不可用。请重新解析并选择封面。";
pub(crate) const WRITE_FAILED: &str = "所选来源封面未写入文件。请检查来源图片后重试。";
pub(crate) const MISSING: &str = "来源没有可保存的封面。";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Choice {
    pub media_key: String,
    pub id: String,
    pub signature: String,
}

impl Choice {
    pub fn validate(&self) -> Result<(), String> {
        let source = match self.media_key.split_once('\n') {
            Some((url, index)) if index.parse::<u32>().is_ok_and(|index| index > 0) => url,
            Some(_) => return Err("所选来源封面的条目编号无效。".into()),
            None => &self.media_key,
        };
        if source.len() > 8192
            || source.chars().any(char::is_control)
            || web_url(source).is_none()
            || !valid_id(&self.id)
            || self.signature.len() != 64
            || !self
                .signature
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("所选来源封面无效。".into());
        }
        Ok(())
    }

    pub fn matches(&self, item: &MediaItem) -> bool {
        self.media_key == item.identity()
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SourceCover {
    pub id: String,
    pub signature: String,
    pub url: String,
    pub extension: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

pub(crate) fn list(document: &Value) -> Vec<SourceCover> {
    let document = document["entries"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry.is_object()))
        .unwrap_or(document);
    let Some(thumbnails) = document["thumbnails"].as_array() else {
        return Vec::new();
    };
    let mut ids = HashSet::new();
    let mut duplicates = HashSet::new();
    for id in thumbnails.iter().filter_map(|entry| entry["id"].as_str()) {
        if !ids.insert(id) {
            duplicates.insert(id);
        }
    }
    thumbnails
        .iter()
        .rev()
        .filter_map(|entry| {
            let id = entry["id"]
                .as_str()
                .filter(|id| valid_id(id) && !duplicates.contains(id))?;
            let raw_url = entry["url"].as_str().filter(|url| url.len() <= 8192)?;
            let url = web_url(raw_url)?;
            let extension = extension(entry["ext"].as_str(), &url)?;
            let dimension = |key: &str| {
                entry[key]
                    .as_u64()
                    .filter(|value| (1..=32_768).contains(value))
                    .map(|value| value as u32)
            };
            let width = dimension("width");
            let height = dimension("height");
            let asset = raw_url.split(['?', '#']).next().unwrap_or(raw_url);
            let key = format!(
                "{asset}\n{}\n{}",
                width.map_or_else(String::new, |value| value.to_string()),
                height.map_or_else(String::new, |value| value.to_string())
            );
            Some(SourceCover {
                id: id.to_owned(),
                signature: hex::encode(Sha256::digest(key.as_bytes())),
                url: url.into(),
                extension,
                width,
                height,
            })
        })
        .take(60)
        .collect()
}

pub(crate) fn extension(extension: Option<&str>, url: &url::Url) -> Option<String> {
    let extension = extension
        .unwrap_or_else(|| {
            let filename = url.path().rsplit('/').next().unwrap_or_default();
            filename
                .rsplit_once('.')
                .map(|(_, ext)| ext)
                .filter(|ext| {
                    !ext.is_empty() && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
                .unwrap_or("jpg")
        })
        .to_ascii_lowercase();
    is_thumbnail_extension(&extension).then_some(extension)
}

pub(crate) fn saved(directory: &Path) -> bool {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry
                .path()
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| is_thumbnail_extension(&ext.to_ascii_lowercase()))
                && entry
                    .metadata()
                    .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        })
}

pub(crate) fn configure(command: &mut Command, choice: &Choice) -> Result<TempDir, String> {
    let error = |error| format!("无法准备来源封面选择。{error}");
    let plugin = Builder::new()
        .prefix("quickdownload-postprocessor-")
        .tempdir()
        .map_err(error)?;
    let package = plugin
        .path()
        .join("quickdownload/yt_dlp_plugins/postprocessor");
    fs::create_dir_all(&package)
        .and_then(|()| {
            fs::write(
                package.join("quickdownload_source_cover.py"),
                include_str!("source_cover.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .env("QD_SOURCE_COVER_ID", &choice.id)
        .env("QD_SOURCE_COVER_SIGNATURE", &choice.signature)
        .env("QD_SOURCE_COVER_UNAVAILABLE", UNAVAILABLE)
        .arg("--plugin-dirs")
        .arg(plugin.path())
        .args(["--use-postprocessor", "QuickDownloadSourceCover:when=video"]);
    Ok(plugin)
}
