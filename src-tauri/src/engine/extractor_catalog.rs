use super::{format_label, wechat_channels, Tools};
use crate::{connection::Connection, model::web_url};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncReadExt;

const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
const MAX_URL_BYTES: usize = 8 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
const BROKEN: &str = " (CURRENTLY BROKEN)";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Extractor {
    name: String,
    broken: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Catalog {
    version: Option<String>,
    entries: Vec<Extractor>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkMatch {
    entries: Vec<Extractor>,
    local_support: Option<&'static str>,
}

impl Tools {
    pub(crate) async fn extractor_catalog(&self) -> Result<Catalog, String> {
        let (names, descriptions, version) = tokio::join!(
            self.extractor_information("--list-extractors", None),
            self.extractor_information("--extractor-descriptions", None),
            self.extractor_information("--version", None),
        );
        let mut entries = listed_extractors(&names?, None);
        if entries.is_empty() {
            return Err("yt-dlp 没有返回提取器清单。请检查下载引擎后重试。".into());
        }
        if let Ok(descriptions) = descriptions {
            let mut descriptions = descriptions
                .lines()
                .filter_map(|line| {
                    let (name, description) = line.split_once(": ")?;
                    let label = format_label(description, 500)?;
                    Some((name.trim().to_ascii_lowercase(), label))
                })
                .collect::<HashMap<_, _>>();
            for entry in &mut entries {
                entry.description = descriptions.remove(&entry.name.to_ascii_lowercase());
            }
        }
        let version = version
            .ok()
            .and_then(|text| text.lines().next().and_then(|line| format_label(line, 120)));
        Ok(Catalog { version, entries })
    }

    pub(crate) async fn match_extractor(
        &self,
        input: &str,
        connection: &Connection,
    ) -> Result<LinkMatch, String> {
        let url = (input.len() <= MAX_URL_BYTES && !input.chars().any(char::is_control))
            .then(|| web_url(input))
            .flatten()
            .filter(|url| url.as_str().len() <= MAX_URL_BYTES)
            .ok_or("请填写有效的 HTTP 或 HTTPS 链接。")?;
        let output = self
            .extractor_information("--list-extractors", Some(url.as_str()))
            .await?;
        let entries = listed_extractors(&output, Some(url.as_str()));
        let local_support = if wechat_channels::is_playback_link(url.as_str()) {
            Some("微信视频号播放链接 · 可直接解析仍然有效的链接")
        } else if wechat_channels::media_host(url.as_str()) {
            Some("微信视频号媒体直链 · 支持可读取的 MP4")
        } else if wechat_channels::share(url.as_str()).is_some() {
            Some(if connection.wechat_channels_port.is_some() {
                "微信视频号分享链接 · 已配置本机解析服务"
            } else {
                "微信视频号分享链接 · 自动检测默认端口的本机解析服务"
            })
        } else {
            None
        };
        Ok(LinkMatch {
            entries,
            local_support,
        })
    }

    async fn extractor_information(&self, flag: &str, url: Option<&str>) -> Result<String, String> {
        let mut connection = Connection::default().prepare(None)?;
        connection.bypass_cache();
        let (mut command, _cache) = self.command(&connection).await?;
        command
            .arg(flag)
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(url) = url {
            command.args(["--", url]);
        }
        let mut child = command.spawn().map_err(|_| "无法启动 yt-dlp 查询提取器")?;
        let output = child.stdout.take().ok_or("无法读取 yt-dlp 的提取器输出")?;
        tokio::time::timeout(TIMEOUT, async {
            let mut bytes = Vec::new();
            output
                .take((MAX_OUTPUT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .await
                .map_err(|_| "读取 yt-dlp 提取器清单时失败")?;
            if bytes.len() > MAX_OUTPUT_BYTES {
                return Err("yt-dlp 提取器输出超出大小限制。".into());
            }
            if !child
                .wait()
                .await
                .map_err(|_| "无法完成 yt-dlp 提取器查询")?
                .success()
            {
                return Err("yt-dlp 无法查询提取器。请检查下载引擎后重试。".into());
            }
            String::from_utf8(bytes).map_err(|_| "yt-dlp 返回了无法读取的提取器信息。".into())
        })
        .await
        .map_err(|_| "yt-dlp 提取器查询超时。")?
    }
}

fn listed_extractors(output: &str, matched_url: Option<&str>) -> Vec<Extractor> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut previous = None;
    for line in output.lines() {
        let entry = if line.starts_with(char::is_whitespace) {
            if matched_url != Some(line.trim()) {
                continue;
            }
            previous.take()
        } else {
            let line = line.trim();
            let name = line.strip_suffix(BROKEN).unwrap_or(line);
            let entry = format_label(name, 160).map(|name| Extractor {
                name,
                broken: line.ends_with(BROKEN),
                description: None,
            });
            if matched_url.is_some() {
                previous = entry;
                continue;
            }
            entry
        };
        if let Some(entry) = entry {
            if seen.insert(entry.name.to_ascii_lowercase()) {
                entries.push(entry);
            }
        }
    }
    if matched_url.is_some()
        && entries
            .iter()
            .any(|entry| !entry.name.eq_ignore_ascii_case("generic"))
    {
        entries.retain(|entry| !entry.name.eq_ignore_ascii_case("generic"));
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_preserves_labels_and_deduplicates_generic() {
        let output = "Bilibili category extractor\r\nOldSite (CURRENTLY BROKEN)\r\ngeneric\r\n  https://example.test/entry\r\ngeneric\r\n";
        let entries = listed_extractors(output, None);
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["Bilibili category extractor", "OldSite", "generic"]
        );
        assert!(!entries[0].broken);
        assert!(entries[1].broken);
    }

    #[test]
    fn url_matching_reads_only_the_requested_echo_and_keeps_specific_rules() {
        let target = "https://example.test/signed?token=fixture";
        let output = format!("Generic\n  {target}\nExample (CURRENTLY BROKEN)\n  https://other.test/no-match\n  {target}\n  {target}\nExamplePlaylist\n  {target}\n");
        let entries = listed_extractors(&output, Some(target));
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["Example", "ExamplePlaylist"]
        );
        assert!(entries[0].broken);
        assert_eq!(
            listed_extractors(&output, Some("https://other.test/no-match"))[0].name,
            "Example"
        );
        assert!(listed_extractors(&output, Some("https://example.test/elsewhere")).is_empty());
    }

    #[tokio::test]
    #[ignore = "requires the bundled yt-dlp executable"]
    async fn bundled_catalog_and_link_matching_do_not_request_the_target() {
        let scratch = tempfile::tempdir().unwrap();
        let resources = std::path::PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, scratch.path().join("cache"));
        let catalog = tools.extractor_catalog().await.unwrap();
        assert!(catalog.version.is_some());
        assert!(catalog.entries.len() > 1000);
        let search = catalog
            .entries
            .iter()
            .find(|entry| entry.name == "BiliBiliSearch")
            .unwrap();
        assert!(search
            .description
            .as_deref()
            .unwrap()
            .contains("bilisearch:"));
        assert!(catalog.entries.iter().any(|entry| entry.broken));
        let connection = Connection::default();
        for (url, expected) in [
            (
                "https://space.bilibili.com/3985676/video",
                "BilibiliSpaceVideo",
            ),
            (
                "https://www.douyin.com/jingxuan?modal_id=7687104957715156287",
                "Douyin",
            ),
        ] {
            let matched = tools.match_extractor(url, &connection).await.unwrap();
            assert!(
                matched.entries.iter().any(|entry| entry.name == expected),
                "{:?}",
                matched.entries
            );
        }
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let target = format!(
            "http://{}/local.mp4?token=fixture",
            listener.local_addr().unwrap()
        );
        let result = tools.match_extractor(&target, &connection).await.unwrap();
        assert_eq!(result.entries.len(), 1);
        assert_eq!(result.entries[0].name, "generic");
        assert!(!serde_json::to_string(&result).unwrap().contains("token="));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
        let result = tools
            .match_extractor("https://weixin.qq.com/sph/TestShare01", &connection)
            .await
            .unwrap();
        assert!(result.local_support.unwrap().contains("微信视频号"));
        assert!(tools
            .match_extractor("https://person:secret@example.test/video", &connection)
            .await
            .is_err());
    }
}
