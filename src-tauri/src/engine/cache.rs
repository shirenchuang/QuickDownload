use super::Tools;
use serde::Serialize;
use std::{fs, io::ErrorKind, path::Path};

const BUSY: &str = "正在使用解析缓存。请等当前解析或下载结束后再清理。";
const READ_FAILED: &str = "无法查看解析缓存。请检查应用数据目录的访问权限。";
const CLEAR_FAILED: &str = "无法清理解析缓存。请检查应用数据目录的访问权限后重试。";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub(crate) struct CacheUsage {
    pub files: u64,
    pub bytes: u64,
}

impl Tools {
    pub(crate) async fn cache_usage(&self) -> Result<CacheUsage, String> {
        let lease = self.cache_access.clone().read_owned().await;
        let path = self.cache.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            usage(&path)
        })
        .await
        .map_err(|_| READ_FAILED)?
        .map_err(str::to_owned)
    }

    pub(crate) async fn clear_cache(&self) -> Result<CacheUsage, String> {
        let lease = self
            .cache_access
            .clone()
            .try_write_owned()
            .map_err(|_| BUSY)?;
        let path = self.cache.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            if !cache_exists(&path)? {
                return Ok(CacheUsage::default());
            }
            let removed = usage(&path).unwrap_or_default();
            match fs::remove_dir_all(&path) {
                Ok(()) => Ok(removed),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(removed),
                Err(_) => Err(CLEAR_FAILED),
            }
        })
        .await
        .map_err(|_| CLEAR_FAILED)?
        .map_err(str::to_owned)
    }
}

fn cache_exists(path: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !redirects(&metadata) => Ok(true),
        Ok(_) => Err("解析缓存位置异常。请核对应用数据目录。"),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(READ_FAILED),
    }
}

fn redirects(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

fn usage(path: &Path) -> Result<CacheUsage, &'static str> {
    if !cache_exists(path)? {
        return Ok(CacheUsage::default());
    }
    let mut totals = CacheUsage::default();
    let mut directories = vec![path.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err(READ_FAILED),
        };
        for entry in entries {
            let entry = entry.map_err(|_| READ_FAILED)?;
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => return Err(READ_FAILED),
            };
            if redirects(&metadata) {
                continue;
            }
            if metadata.is_dir() {
                directories.push(entry.path());
            } else if metadata.is_file() {
                totals.files = totals.files.saturating_add(1);
                totals.bytes = totals.bytes.saturating_add(metadata.len());
            }
        }
    }
    Ok(totals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::Connection;

    #[tokio::test]
    async fn clear_requires_the_cached_engine_lease_to_finish_and_preserves_siblings() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("engine-cache");
        fs::create_dir_all(cache.join("youtube-sigfuncs")).unwrap();
        fs::write(cache.join("youtube-sigfuncs/a.json"), "cached").unwrap();
        fs::write(cache.join("b.json"), "second").unwrap();
        let settings = root.path().join("queue.sqlite3");
        fs::write(&settings, "fixture state").unwrap();
        let tools = Tools::discover(root.path(), cache.clone());
        let refreshed = tools.refreshed();
        let totals = CacheUsage {
            files: 2,
            bytes: 12,
        };
        assert_eq!(tools.cache_usage().await.unwrap(), totals);
        let active = tools.cache_access.clone().read_owned().await;
        assert_eq!(refreshed.clear_cache().await.unwrap_err(), BUSY);
        assert!(cache.join("b.json").exists());
        drop(active);
        assert_eq!(refreshed.clear_cache().await.unwrap(), totals);
        assert!(!cache.exists());
        assert_eq!(tools.cache_usage().await.unwrap(), CacheUsage::default());
        assert_eq!(tools.clear_cache().await.unwrap(), CacheUsage::default());
        assert_eq!(fs::read_to_string(settings).unwrap(), "fixture state");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cache_maintenance_rejects_a_linked_root_and_leaves_link_targets_intact() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("engine-cache");
        let downloads = root.path().join("downloads");
        fs::create_dir(&downloads).unwrap();
        let media = downloads.join("keep.mp4");
        fs::write(&media, "fixture download").unwrap();
        let tools = Tools::discover(root.path(), cache.clone());
        symlink(&downloads, &cache).unwrap();
        assert!(tools.cache_usage().await.is_err());
        assert!(tools.clear_cache().await.is_err());
        fs::remove_file(&cache).unwrap();
        fs::create_dir(&cache).unwrap();
        symlink(&downloads, cache.join("other")).unwrap();
        assert_eq!(tools.clear_cache().await.unwrap(), CacheUsage::default());
        assert_eq!(fs::read_to_string(media).unwrap(), "fixture download");
    }

    #[tokio::test]
    #[ignore = "requires bundled yt-dlp"]
    async fn bundled_engine_reuses_bypasses_and_rebuilds_its_cache() {
        let root = tempfile::tempdir().unwrap();
        let resources = std::path::PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = Tools::discover(&resources, root.path().join("engine-cache"));
        let plugins = root.path().join("plugins");
        let files = plugins.join("fixture/yt_dlp_plugins/extractor");
        fs::create_dir_all(&files).unwrap();
        fs::write(
            files.join("cache_fixture.py"),
            r#"
from yt_dlp.extractor.common import InfoExtractor

class QuickDownloadCacheFixtureIE(InfoExtractor):
    _VALID_URL = r'http://127\.0\.0\.1:9/(?P<id>cache-fixture)'

    def _real_extract(self, url):
        cache = self._downloader.cache
        count = cache.load('cache-test', 'counter', default=0) + 1
        cache.store('cache-test', 'counter', count)
        return {'id': self._match_id(url), 'title': f'fixture-{count}',
                'ext': 'mp4', 'url': 'http://127.0.0.1:9/media.mp4'}
"#,
        )
        .unwrap();

        async fn probe(tools: &Tools, plugins: &Path, connection: &Connection) -> String {
            let prepared = connection.prepare(None).unwrap();
            let (mut command, lease) = tools.command(&prepared).await.unwrap();
            assert_eq!(lease.is_none(), connection.disable_extractor_cache);
            let result = command
                .env_remove("YTDLP_NO_PLUGINS")
                .arg("--plugin-dirs")
                .arg(plugins)
                .args([
                    "--use-extractors",
                    "QuickDownloadCacheFixture",
                    "--simulate",
                    "--print",
                    "%(title)s",
                    "--",
                    "http://127.0.0.1:9/cache-fixture",
                ])
                .output()
                .await
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        }

        let default: Connection = serde_json::from_str("{}").unwrap();
        let bypass: Connection = serde_json::from_str(r#"{"disableExtractorCache":true}"#).unwrap();
        assert_eq!(probe(&tools, &plugins, &default).await, "fixture-1");
        let before = tools.cache_usage().await.unwrap();
        assert_eq!(before.files, 1);
        assert!(before.bytes > 0);
        assert_eq!(probe(&tools, &plugins, &bypass).await, "fixture-1");
        assert_eq!(tools.cache_usage().await.unwrap(), before);
        assert_eq!(
            probe(&tools.refreshed(), &plugins, &default).await,
            "fixture-2"
        );
        assert_eq!(tools.clear_cache().await.unwrap().files, 1);
        assert_eq!(tools.cache_usage().await.unwrap().files, 0);
        assert_eq!(probe(&tools, &plugins, &bypass).await, "fixture-1");
        assert_eq!(tools.cache_usage().await.unwrap().files, 0);
        assert_eq!(probe(&tools, &plugins, &default).await, "fixture-1");
    }
}
