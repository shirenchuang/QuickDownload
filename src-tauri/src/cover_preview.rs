use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header::REFERER, redirect::Policy, Client, ClientBuilder};
use serde::Serialize;
use serde_json::Value;
use std::{collections::HashSet, sync::OnceLock, time::Duration};
use url::Url;

use crate::{connection::Connection, site_limits::site_for_url};

const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;
const MAX_PREVIEW_URLS: usize = 4;

fn is_bilibili_cdn(host: &str) -> bool {
    let Some((node, domain)) = host.split_once('.') else {
        return false;
    };
    matches!(domain, "hdslb.com" | "biliimg.com") && matches!(node.as_bytes(), [b'i', b'0'..=b'9'])
}

fn thumbnail_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.len() > 8192 {
        return None;
    }
    let absolute = raw.starts_with("//").then(|| format!("https:{raw}"));
    let mut url = crate::model::web_url(absolute.as_deref().unwrap_or(raw))?;
    if url.scheme() == "http" && url.host_str().is_some_and(is_bilibili_cdn) {
        url.set_scheme("https").ok()?;
    }
    Some(url)
}

pub(crate) fn thumbnail_candidates<'a>(urls: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    urls.filter_map(thumbnail_url)
        .map(|mut url| {
            url.set_fragment(None);
            String::from(url)
        })
        .filter(|url| url.len() <= 8192 && seen.insert(url.clone()))
        .take(MAX_PREVIEW_URLS)
        .collect()
}

pub(crate) fn media_candidates(document: &Value) -> Vec<String> {
    thumbnail_candidates(
        document["thumbnail"].as_str().into_iter().chain(
            document["thumbnails"]
                .as_array()
                .into_iter()
                .flatten()
                .rev()
                .filter_map(|image| image["url"].as_str()),
        ),
    )
}

fn native_preview_url(raw: &str, site: &str) -> Option<Url> {
    let mut url = thumbnail_url(raw)?;
    let host = url.host_str()?;
    let path = url.path();
    let allowed = match site {
        "bilibili.com" | "space.bilibili.com" => is_bilibili_cdn(host) && path.starts_with("/bfs/"),
        "youtube.com" => {
            host == "i.ytimg.com" && (path.starts_with("/vi/") || path.starts_with("/vi_webp/"))
        }
        _ => false,
    };
    if url.scheme() != "https" || url.port().is_some() || !allowed {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

fn image_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some("image/png"),
        b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => Some("image/gif"),
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => Some("image/webp"),
        _ => None,
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum Preview {
    Browser,
    Image { data: String },
    Unavailable,
}

pub(crate) async fn preview(source: &str, raw: &str, connection: &Connection) -> Preview {
    let Some(site) = site_for_url(source) else {
        return Preview::Browser;
    };
    let Some(url) = native_preview_url(raw, &site) else {
        return Preview::Browser;
    };
    let (direct, proxy) = connection.network_for(Some(&site));
    let referer = matches!(site.as_str(), "bilibili.com" | "space.bilibili.com")
        .then_some("https://www.bilibili.com/");
    match image(url, direct, proxy, referer).await {
        Some(data) => Preview::Image { data },
        None if direct || proxy.is_some() => Preview::Unavailable,
        None => Preview::Browser,
    }
}

fn client_builder() -> ClientBuilder {
    Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(5))
}

async fn image(
    url: Url,
    direct: bool,
    proxy: Option<&str>,
    referer: Option<&str>,
) -> Option<String> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let client = if direct {
        client_builder().no_proxy().build().ok()?
    } else if let Some(proxy) = proxy {
        client_builder()
            .proxy(reqwest::Proxy::all(proxy).ok()?)
            .build()
            .ok()?
    } else {
        CLIENT
            .get_or_init(|| client_builder().build().ok())
            .as_ref()?
            .clone()
    };
    let mut request = client.get(url);
    if let Some(referer) = referer {
        request = request.header(REFERER, referer);
    }
    let mut response = request.send().await.ok()?;
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|bytes| bytes > MAX_IMAGE_BYTES as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > MAX_IMAGE_BYTES - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let mime = image_type(&bytes)?;
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_addresses_allow_only_the_public_image_cdn() {
        assert_eq!(
            native_preview_url(" //i0.hdslb.com/bfs/archive/a.jpg#preview ", "bilibili.com")
                .unwrap()
                .as_str(),
            "https://i0.hdslb.com/bfs/archive/a.jpg"
        );
        assert_eq!(
            thumbnail_url("http://i2.biliimg.com/bfs/archive/a.png")
                .unwrap()
                .scheme(),
            "https"
        );
        for url in [
            "https://i0.hdslb.com.example/bfs/a",
            "https://i0.hdslb.com@127.0.0.1/bfs/a",
            "https://user@i0.hdslb.com/bfs/a",
            "https://i0.hdslb.com:444/bfs/a",
            "https://i0.hdslb.com/bfs/../redirect",
            "data:image/svg+xml,<svg/>",
        ] {
            assert!(native_preview_url(url, "bilibili.com").is_none(), "{url}");
        }
        assert_eq!(image_type(b"RIFF1234WEBP123"), Some("image/webp"));
        assert_eq!(image_type(b"<svg>"), None);
        let youtube = "https://i.ytimg.com/vi_webp/video-id/hqdefault.webp";
        assert!(native_preview_url(youtube, "youtube.com").is_some());
        assert!(native_preview_url(youtube, "bilibili.com").is_none());
        assert!(native_preview_url(youtube, "unknown.example").is_none());
        assert!(native_preview_url("https://i.ytimg.com/redirect", "youtube.com").is_none());
        assert!(native_preview_url("http://i.ytimg.com/vi/id/a", "youtube.com").is_none());
    }

    #[tokio::test]
    async fn request_uses_site_proxy_and_does_not_fall_back_to_browser_on_refusal() {
        use crate::connection::SiteNetwork;
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        proxy.set_nonblocking(true).unwrap();
        let address = proxy.local_addr().unwrap();
        let listener = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match proxy.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(std::time::Instant::now() < deadline);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("proxy listener: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            stream
                .write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            line
        });
        let mut connection = Connection {
            direct: true,
            ..Default::default()
        };
        connection.site_networks.insert(
            "youtube.com".into(),
            SiteNetwork::Proxy {
                url: format!("http://{address}"),
            },
        );
        let result = preview(
            "https://youtu.be/video-id",
            "https://i.ytimg.com/vi/video-id/hqdefault.jpg",
            &connection,
        )
        .await;
        assert!(matches!(result, Preview::Unavailable));
        assert_eq!(
            listener.join().unwrap().trim(),
            "CONNECT i.ytimg.com:443 HTTP/1.1"
        );
    }

    #[test]
    fn source_candidates_keep_priority_and_skip_unusable_duplicates() {
        let oversized = format!("https://cdn.example/{}", "x".repeat(8192));
        let urls = [
            "//i1.hdslb.com/bfs/archive/cover.jpg#first",
            "http://i1.hdslb.com/bfs/archive/cover.jpg",
            "file:///tmp/cover.jpg",
            "https://name:secret@cdn.example/cover.jpg",
            oversized.as_str(),
            "https://cdn.example/cover.webp?style=wide",
            "https://cdn.example/cover.webp?style=square",
            "https://cdn.example/cover.png",
            "https://cdn.example/cover-small.jpg",
        ];
        assert_eq!(
            thumbnail_candidates(urls.into_iter()),
            [
                "https://i1.hdslb.com/bfs/archive/cover.jpg",
                "https://cdn.example/cover.webp?style=wide",
                "https://cdn.example/cover.webp?style=square",
                "https://cdn.example/cover.png",
            ]
        );
    }
}
