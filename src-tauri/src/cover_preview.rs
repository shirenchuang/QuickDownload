use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{header::REFERER, redirect::Policy, Client};
use std::{sync::OnceLock, time::Duration};
use url::Url;

const MAX_IMAGE_BYTES: usize = 3 * 1024 * 1024;

fn is_bilibili_cdn(host: &str) -> bool {
    let Some((node, domain)) = host.split_once('.') else {
        return false;
    };
    matches!(domain, "hdslb.com" | "biliimg.com") && matches!(node.as_bytes(), [b'i', b'0'..=b'9'])
}

pub(crate) fn thumbnail_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    let absolute = raw.starts_with("//").then(|| format!("https:{raw}"));
    let mut url = crate::model::web_url(absolute.as_deref().unwrap_or(raw))?;
    if url.scheme() == "http" && url.host_str().is_some_and(is_bilibili_cdn) {
        url.set_scheme("https").ok()?;
    }
    Some(url)
}

fn bilibili_preview_url(raw: &str) -> Option<Url> {
    let mut url = thumbnail_url(raw)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.host_str().is_some_and(is_bilibili_cdn)
        || !url.path().starts_with("/bfs/")
    {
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

pub(crate) async fn bilibili_preview(raw: &str) -> Option<String> {
    let url = bilibili_preview_url(raw)?;
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            Client::builder()
                .redirect(Policy::none())
                .timeout(Duration::from_secs(8))
                .build()
                .ok()
        })
        .as_ref()?;
    let mut response = client
        .get(url)
        .header(REFERER, "https://www.bilibili.com/")
        .send()
        .await
        .ok()?;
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
            bilibili_preview_url(" //i0.hdslb.com/bfs/archive/a.jpg#preview ")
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
            assert!(bilibili_preview_url(url).is_none(), "{url}");
        }
        assert_eq!(image_type(b"RIFF1234WEBP123"), Some("image/webp"));
        assert_eq!(image_type(b"<svg>"), None);
    }
}
