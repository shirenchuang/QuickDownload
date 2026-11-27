use crate::{
    connection::Connection,
    model::{web_url, MediaItem},
};
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{Mutex, Semaphore},
};
use url::Url;

const FORMAT_PREFIX: &str = "dy-web-";
const MAX_HTML: u64 = 8 * 1024 * 1024;
const MAX_CACHE: usize = 16;
const CACHE_TTL: Duration = Duration::from_secs(120);
const BROWSER_TIMEOUT: Duration = Duration::from_secs(20);
pub(super) const UNAVAILABLE: &str =
    "抖音访客会话暂未返回这条作品的完整视频。确认网页能播放正片后，可以重新解析。";

struct CachedWork {
    fetched: Instant,
    document: Value,
}

#[derive(Default)]
struct Cache {
    works: Mutex<BTreeMap<(String, bool), CachedWork>>,
}

#[derive(Clone, Default)]
pub(super) struct GuestPlayback {
    browser: Option<PathBuf>,
    cache: Arc<Cache>,
}

static BROWSER_SLOTS: Semaphore = Semaphore::const_new(2);
static RENDER_DATA: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?is)<script\b[^>]*\bid\s*=\s*["']RENDER_DATA["'][^>]*>(.*?)</script\s*>"#)
        .expect("Douyin page data pattern")
});

impl GuestPlayback {
    pub(super) fn discover() -> Self {
        if cfg!(test) {
            Self::default()
        } else {
            Self {
                browser: discover_browser(),
                ..Self::default()
            }
        }
    }

    pub(super) fn is_available(&self, connection: &Connection) -> bool {
        self.browser.is_some() && connection.allows_douyin_guest()
    }

    pub(super) async fn resolve(&self, input: &str, connection: &Connection) -> Option<Value> {
        let browser = self
            .browser
            .as_deref()
            .filter(|_| self.is_available(connection))?;
        let (direct, _) = connection.network_for(Some(crate::connection::DOUYIN_SITE));
        let id = match work_id(input) {
            Some(id) => id,
            None => resolve_shared_link(input, direct).await?,
        };
        let key = (id.clone(), direct);
        if let Some(document) = self.cached(&key).await {
            return Some(document);
        }
        let permit = tokio::time::timeout(BROWSER_TIMEOUT, BROWSER_SLOTS.acquire())
            .await
            .ok()?
            .ok()?;
        if let Some(document) = self.cached(&key).await {
            return Some(document);
        }
        let browser = browser.to_owned();
        let lookup_id = id.clone();
        // Complete process cleanup even when the worker or plan cancels its wait.
        let html = tokio::spawn(async move {
            let _permit = permit;
            browse(&browser, &lookup_id, direct).await
        })
        .await
        .ok()??;
        let document = parse_work(&html, &id)?;
        let mut works = self.cache.works.lock().await;
        if works.len() >= MAX_CACHE {
            if let Some(oldest) = works
                .iter()
                .min_by_key(|(_, work)| work.fetched)
                .map(|(key, _)| key.clone())
            {
                works.remove(&oldest);
            }
        }
        works.insert(
            key,
            CachedWork {
                fetched: Instant::now(),
                document: document.clone(),
            },
        );
        Some(document)
    }

    async fn cached(&self, key: &(String, bool)) -> Option<Value> {
        self.cache
            .works
            .lock()
            .await
            .get(key)
            .filter(|work| work.fetched.elapsed() < CACHE_TTL)
            .map(|work| work.document.clone())
    }

    pub(super) async fn set_target(
        &self,
        command: &mut Command,
        item: &MediaItem,
        connection: &Connection,
    ) -> Result<Option<NamedTempFile>, String> {
        if !is_guest_item(item) {
            command.args(["--", &item.url]);
            return Ok(None);
        }
        let document = self
            .resolve(&item.url, connection)
            .await
            .ok_or(UNAVAILABLE)?;
        super::load_media_document(command, &document, "抖音").map(Some)
    }
}

pub(super) fn is_guest_item(item: &MediaItem) -> bool {
    item.douyin_guest_playback && work_id(&item.url).is_some()
}

fn work_id(input: &str) -> Option<String> {
    let url = web_url(input)?;
    if !matches!(url.host_str(), Some("douyin.com" | "www.douyin.com")) || url.port().is_some() {
        return None;
    }
    let id = url.path().strip_prefix("/video/")?.trim_end_matches('/');
    ((16..=20).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| id.to_owned())
}

fn is_shared_link(url: &Url) -> bool {
    url.host_str() == Some("v.douyin.com") && url.port().is_none() && url.path() != "/"
}

async fn resolve_shared_link(input: &str, direct: bool) -> Option<String> {
    let mut url = web_url(input).filter(is_shared_link)?;
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5));
    if direct {
        builder = builder.no_proxy();
    }
    let client = builder.build().ok()?;
    for _ in 0..3 {
        let response = client.get(url.clone()).send().await.ok()?;
        if !response.status().is_redirection() {
            return None;
        }
        url = url
            .join(
                response
                    .headers()
                    .get(reqwest::header::LOCATION)?
                    .to_str()
                    .ok()?,
            )
            .ok()?;
        if let Some(id) = work_id(url.as_str()) {
            return Some(id);
        }
        if !is_shared_link(&url) {
            return None;
        }
    }
    None
}

async fn browse(browser: &Path, id: &str, direct: bool) -> Option<String> {
    let profile = tempfile::tempdir().ok()?;
    let mut command = Command::new(browser);
    command.args([
        "--headless",
        "--dump-dom",
        "--timeout=10000",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-background-networking",
    ]);
    let mut dir = std::ffi::OsString::from("--user-data-dir=");
    dir.push(profile.path());
    command.arg(dir);
    if direct {
        command.arg("--no-proxy-server");
    }
    command
        .arg(format!("https://www.douyin.com/jingxuan?modal_id={id}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().ok()?;
    let pid = child.id();
    let mut stdout = child.stdout.take()?.take(MAX_HTML + 1);
    let mut bytes = Vec::new();
    let capture = tokio::time::timeout(BROWSER_TIMEOUT, async {
        stdout.read_to_end(&mut bytes).await.ok()?;
        if bytes.len() as u64 > MAX_HTML || !child.wait().await.ok()?.success() {
            return None;
        }
        String::from_utf8(bytes).ok()
    })
    .await;
    match capture {
        Ok(Some(html)) => Some(html),
        _ => {
            super::terminate(&mut child, pid).await;
            None
        }
    }
}

fn parse_work(html: &str, id: &str) -> Option<Value> {
    let source = RENDER_DATA.captures(html)?.get(1)?.as_str().trim();
    let text = if source.starts_with('{') {
        std::borrow::Cow::Borrowed(source)
    } else {
        percent_decode_str(source).decode_utf8().ok()?
    };
    let data: Value = serde_json::from_str(&text).ok()?;
    let work = &data["app"]["videoDetail"];
    if work["awemeId"].as_str() != Some(id)
        || ["isAds", "preventDownload"].iter().any(|key| {
            matches!(work.get(key), Some(Value::Bool(true)))
                || work[key].as_u64().is_some_and(|value| value != 0)
        })
    {
        return None;
    }
    let video = &work["video"];
    let duration = video["duration"].as_f64().filter(|value| *value > 0.0)? / 1000.0;
    let mut formats = BTreeMap::new();
    for variant in video["bitRateList"].as_array()?.iter().take(40) {
        if variant["format"].as_str() != Some("mp4") {
            continue;
        }
        let Some((width, height, address)) = variant["width"]
            .as_u64()
            .filter(|value| (1..=16_384).contains(value))
            .zip(
                variant["height"]
                    .as_u64()
                    .filter(|value| (1..=16_384).contains(value)),
            )
            .zip(variant["playAddr"].as_array().and_then(|sources| {
                sources
                    .iter()
                    .take(4)
                    .filter_map(|source| source["src"].as_str())
                    .find(|source| is_cdn(source))
            }))
            .map(|((width, height), address)| (width, height, address))
        else {
            continue;
        };
        let hevc = variant["isH265"]
            .as_bool()
            .unwrap_or(variant["isH265"].as_u64() == Some(1));
        let (codec, key) = if hevc {
            ("hevc", "hevc")
        } else {
            ("avc1", "h264")
        };
        let bitrate = variant["bitRate"].as_f64().unwrap_or_default() / 1000.0;
        let format_id = format!("{FORMAT_PREFIX}{width}x{height}-{key}");
        let entry = json!({"format_id": format_id, "url": address, "ext": "mp4", "protocol": "https",
            "width": width, "height": height, "vcodec": codec, "acodec": "aac", "tbr": bitrate,
            "filesize": variant["dataSize"].as_u64().filter(|size| *size > 0), "fps": variant["fps"].as_f64(),
            "format_note": "网页完整视频"});
        let stored = formats
            .entry((width, height, hevc))
            .or_insert((0.0, Value::Null));
        if stored.1.is_null() || bitrate > stored.0 {
            *stored = (bitrate, entry);
        }
    }
    if formats.is_empty() {
        return None;
    }
    let formats: Vec<_> = formats.into_values().map(|(_, format)| format).collect();
    let url = format!("https://www.douyin.com/video/{id}");
    let title = work["desc"]
        .as_str()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("抖音视频");
    Some(
        json!({"_type": "video", "_qd_douyin_guest": true, "id": id, "extractor": "douyin", "extractor_key": "Douyin",
        "webpage_url": url, "original_url": url, "title": title.chars().take(300).collect::<String>(),
        "uploader": work["authorInfo"]["nickname"].as_str(), "timestamp": work["createTime"].as_i64(),
        "duration": duration, "formats": formats, "subtitles": {}}),
    )
}

fn is_cdn(value: &str) -> bool {
    value.len() <= 8192
        && Url::parse(value).is_ok_and(|url| {
            url.scheme() == "https"
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && url
                    .host_str()
                    .is_some_and(|host| host.ends_with(".douyinvod.com"))
        })
}

fn discover_browser() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(target_os = "macos")]
    for root in std::iter::once(PathBuf::from("/Applications"))
        .chain(std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications")))
    {
        for app in ["Google Chrome", "Microsoft Edge", "Chromium"] {
            candidates.push(root.join(format!("{app}.app/Contents/MacOS/{app}")));
        }
    }
    #[cfg(windows)]
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
    {
        for path in [
            r"Google\Chrome\Application\chrome.exe",
            r"Microsoft\Edge\Application\msedge.exe",
        ] {
            candidates.push(PathBuf::from(&root).join(path));
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&path).filter(|directory| directory.is_absolute()) {
            for name in ["google-chrome", "chromium", "microsoft-edge"] {
                candidates.push(directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)));
            }
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "7687104957715156287";

    #[test]
    fn uses_only_the_requested_works_progressive_sources() {
        let curated = format!("https://www.douyin.com/jingxuan?modal_id={ID}");
        assert_eq!(work_id(&curated).as_deref(), Some(ID));
        assert_eq!(work_id(&format!("{curated}&modal_id={ID}")), None);
        assert_eq!(
            work_id(&curated.replace("douyin.com", "douyin.com.example.test")),
            None
        );

        let address = "https://v26-web.douyinvod.com/source?sig=x%2By";
        let video = json!({"duration": 290900, "bitRateList": [
            {"width": 1280, "height": 720, "format": "mp4", "bitRate": 1200, "isH265": 0, "playAddr": [{"src": address}]},
            {"width": 1280, "height": 720, "format": "mp4", "bitRate": 1000, "isH265": 0, "playAddr": [{"src": "https://v26-web.douyinvod.com/lower"}]},
            {"width": 1920, "height": 1080, "format": "dash", "playAddr": [{"src": address}]},
            {"width": 1080, "height": 1920, "format": "mp4", "playAddr": [{"src": "https://v26-web.douyinvod.com.example.test/preview.mp4"}]}
        ]});
        let wrap = |work: Value| {
            let data = json!({"app": {"videoDetail": work}}).to_string();
            let data =
                percent_encoding::utf8_percent_encode(&data, percent_encoding::NON_ALPHANUMERIC);
            format!("<script id=\"RENDER_DATA\" type=\"application/json\">{data}</script>")
        };
        let parsed = parse_work(&wrap(json!({"awemeId": ID, "video": video})), ID).unwrap();
        assert_eq!(parsed["duration"], 290.9);
        let formats = parsed["formats"].as_array().unwrap();
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0]["url"], address);
        assert_eq!(formats[0]["format_id"], "dy-web-1280x720-h264");
        assert!(parse_work(&wrap(json!({"awemeId": "unrelated", "video": video})), ID).is_none());
        assert!(parse_work(
            &wrap(json!({"awemeId": ID, "preventDownload": true, "video": video})),
            ID
        )
        .is_none());
    }
}
