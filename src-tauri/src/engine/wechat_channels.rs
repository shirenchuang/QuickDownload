use super::{field, format_label};
use crate::{connection::Connection, model::web_url};
use reqwest::{header, Client, Response, StatusCode};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::time::Duration;
use url::Url;

const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
const SERVICE_CHECK_TIMEOUT: Duration = Duration::from_secs(4);
const SHARE_TEST_TIMEOUT: Duration = Duration::from_secs(45);
const MEDIA_TIMEOUT: Duration = Duration::from_secs(8);
const DEFAULT_SERVICE_PORT: u16 = 2022;
const MAX_REPLY_BYTES: usize = 512 * 1024;
const CHANNELS_ORIGIN: &str = "https://channels.weixin.qq.com";
const PLAYBACK_PATH: &str = "/finder-preview/pages/feed";
const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/148.0.0.0 Safari/537.36";
pub(super) const SOURCE: &str = "微信视频号";
pub(super) const SETTINGS_NEEDED: &str =
    "这个视频号分享页没有提供可下载的媒体。请启动视频号下载器，完成分享解析授权后重试。";
const NO_MEDIA: &str = "本机解析服务未返回可以直接播放的腾讯视频号 MP4。请在微信确认作品可访问。";
const SERVICE_AUTH: &str = "本机视频号解析服务需要授权。请在服务中确认登录状态。";
const SERVICE_LIMITED: &str = "本机视频号解析服务限制请求（HTTP 429）。请稍后重试。";
const SITE_LIMITED: &str = "微信视频号限制了这次请求（HTTP 429）。请稍后重试。";
const SERVICE_NEEDS_PAGE: &str =
    "本机服务正在等待授权或视频号页面连接。请检查下载器的分享解析状态，再试一次。";
const PLAYBACK_UNAVAILABLE: &str =
    "这个视频号播放链接未返回可下载的视频，可能已过期。请重新复制播放链接，或从微信复制作品分享链接。";
const PROTECTED_MEDIA: &str =
    "视频号返回了加密媒体。请复制作品的分享链接，尝试获取可直接播放的版本。";

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ServiceStatus {
    Ready,
    NotReady,
    Unreported,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ShareTest {
    title: String,
    author: Option<String>,
    format_count: usize,
}

pub(crate) async fn check_service(port: u16) -> Result<ServiceStatus, String> {
    let response = send_local(
        port,
        "/api/scraper/platform/status",
        None,
        SERVICE_CHECK_TIMEOUT,
    )
    .await?;
    if matches!(
        response.status(),
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Ok(ServiceStatus::Unreported);
    }
    check_local_status(response.status())?;
    let bytes = bounded_reply(response).await?;
    let status = serde_json::from_slice(&bytes)
        .ok()
        .and_then(|value: Value| reported_service_status(&value));
    Ok(match status {
        Some(true) => ServiceStatus::Ready,
        Some(false) => ServiceStatus::NotReady,
        None => ServiceStatus::Unreported,
    })
}

fn reported_service_status(value: &Value) -> Option<bool> {
    if value
        .get("code")
        .is_some_and(|code| code.as_i64() != Some(0))
    {
        return None;
    }
    fn find(value: &Value) -> Option<bool> {
        match value {
            Value::Object(fields)
                if fields.get("key").and_then(Value::as_str) == Some("wxchannels:sph") =>
            {
                fields.get("available").and_then(Value::as_bool)
            }
            Value::Object(fields) => fields.values().find_map(find),
            Value::Array(values) => values.iter().find_map(find),
            _ => None,
        }
    }
    find(value.get("data").unwrap_or(value))
}

pub(crate) async fn test_share(input: &str, connection: &Connection) -> Result<ShareTest, String> {
    let share = share(input).ok_or("请填写有效的微信视频号分享链接。")?;
    connection.validate()?;
    let port = connection
        .wechat_channels_port
        .ok_or("请填写本机解析服务端口。")?;
    let result = tokio::time::timeout(SHARE_TEST_TIMEOUT, resolve_share(&share, connection, port))
        .await
        .map_err(|_| "试解析超时。请检查本机服务和网络，再重试。")??;
    Ok(ShareTest {
        title: field(&result, "title").unwrap_or(SOURCE).to_owned(),
        author: field(&result, "uploader").map(str::to_owned),
        format_count: result["formats"].as_array().map_or(0, Vec::len),
    })
}

pub(super) fn share(input: &str) -> Option<Url> {
    let url = web_url(input)?;
    if url.scheme() != "https" || url.port().is_some() {
        return None;
    }
    let id = match url.host_str()? {
        "weixin.qq.com" => url
            .path()
            .strip_prefix("/sph/")?
            .trim_end_matches('/')
            .to_owned(),
        "channels.weixin.qq.com" if url.path() == "/finder-preview/pages/sph" => {
            let mut ids = url.query_pairs().filter(|(name, _)| name == "id");
            let (_, value) = ids.next()?;
            if ids.next().is_some() {
                return None;
            }
            value.into_owned()
        }
        _ => return None,
    };
    if !(4..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return None;
    }
    Url::parse(&format!("https://weixin.qq.com/sph/{id}")).ok()
}

struct PlaybackLink {
    url: Url,
    token: String,
    export_id: String,
}

impl PlaybackLink {
    fn parse(input: &str) -> Option<Self> {
        let mut url = web_url(input)?;
        if url.scheme() != "https"
            || url.host_str()? != "channels.weixin.qq.com"
            || url.port().is_some()
            || url.path() != PLAYBACK_PATH
        {
            return None;
        }
        let mut token = None;
        let mut export_id = None;
        for (name, value) in url.query_pairs() {
            let field = match name.as_ref() {
                "token" => &mut token,
                "eid" => &mut export_id,
                _ => continue,
            };
            if field.is_some()
                || !(1..=4096).contains(&value.len())
                || !value.bytes().all(|byte| byte.is_ascii_graphic())
            {
                return None;
            }
            *field = Some(value.into_owned());
        }
        url.set_fragment(None);
        Some(Self {
            url,
            token: token?,
            export_id: export_id?,
        })
    }

    fn media_id(&self) -> String {
        let digest = Sha256::digest(self.export_id.as_bytes());
        format!("wechat-feed-{}", hex::encode(&digest[..12]))
    }

    fn request(&self, client: &Client) -> reqwest::RequestBuilder {
        let mut endpoint = self.url.clone();
        endpoint.set_path("/finder-preview/api/feed/get_feed_info");
        endpoint.set_query(None);
        endpoint
            .query_pairs_mut()
            .append_pair("_rid", &uuid::Uuid::new_v4().simple().to_string())
            .append_pair("_pageUrl", &format!("{CHANNELS_ORIGIN}{PLAYBACK_PATH}"));
        client
            .post(endpoint)
            .header(header::ACCEPT, "application/json")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, CHANNELS_ORIGIN)
            .header(header::REFERER, self.url.as_str())
            .body(
                json!({"baseReq":{"generalToken": self.token}, "exportId": self.export_id})
                    .to_string(),
            )
    }
}

pub(super) fn is_playback_link(input: &str) -> bool {
    PlaybackLink::parse(input).is_some()
}

pub(super) fn media_host(input: &str) -> bool {
    direct_media_url(input).is_some()
}

fn direct_media_url(input: &str) -> Option<Url> {
    media_url(input).filter(|url| {
        url.host_str()
            .is_some_and(|host| host.starts_with("finder"))
    })
}

fn media_url(input: &str) -> Option<Url> {
    let url = web_url(input)?;
    if url.scheme() != "https"
        || url.port().is_some()
        || url.fragment().is_some()
        || !url.host_str()?.ends_with(".video.qq.com")
    {
        return None;
    }
    Some(url)
}

pub(super) async fn resolve(input: &str, connection: &Connection) -> Result<Option<Value>, String> {
    if let Some(link) = PlaybackLink::parse(input) {
        let client = media_client(connection, "channels.weixin.qq.com")?;
        let response = link
            .request(&client)
            .send()
            .await
            .map_err(|_| "无法读取视频号播放页。请检查网络后重试。")?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(SITE_LIMITED.into());
        }
        if !response.status().is_success() {
            return Err(PLAYBACK_UNAVAILABLE.into());
        }
        let bytes = bounded_reply(response).await?;
        let payload: Value = serde_json::from_slice(&bytes).map_err(|_| PLAYBACK_UNAVAILABLE)?;
        let profile = feed_profile(&payload, PLAYBACK_UNAVAILABLE)?.ok_or(PLAYBACK_UNAVAILABLE)?;
        let document = resolve_formats(
            &client,
            &link.url,
            &link.media_id(),
            profile,
            PLAYBACK_UNAVAILABLE,
        )
        .await?;
        return Ok(Some(document));
    }
    if let Some(share) = share(input) {
        let port = match connection.wechat_channels_port {
            Some(port) => Some(port),
            None => detect_share_port(DEFAULT_SERVICE_PORT).await?,
        };
        if let Some(port) = port {
            return resolve_share(&share, connection, port).await.map(Some);
        }
    }
    if let Some(url) = direct_media_url(input) {
        let client = media_client(connection, url.host_str().unwrap_or("weixin.qq.com"))?;
        return direct_document(&url, inspect_mp4(&client, &url).await);
    }
    Ok(None)
}

async fn detect_share_port(port: u16) -> Result<Option<u16>, String> {
    match check_service(port).await {
        Ok(ServiceStatus::Ready) => Ok(Some(port)),
        Ok(ServiceStatus::NotReady) => Err(SERVICE_NEEDS_PAGE.into()),
        Ok(ServiceStatus::Unreported) | Err(_) => Ok(None),
    }
}

async fn resolve_share(share: &Url, connection: &Connection, port: u16) -> Result<Value, String> {
    let payload = local_profile(port, share).await?;
    let profile = profile(&payload)?;
    let client = media_client(connection, "weixin.qq.com")?;
    let id = format!("wechat-{}", share.path().trim_start_matches("/sph/"));
    resolve_formats(&client, share, &id, profile, NO_MEDIA).await
}

fn direct_document(origin: &Url, inspection: Inspection) -> Result<Option<Value>, String> {
    match inspection {
        Inspection::Mp4 { url, filesize } => {
            let digest = Sha256::digest(origin.as_str().as_bytes());
            let id = format!("wechat-media-{}", hex::encode(&digest[..12]));
            let format = mp4_format("wx-mp4", &url, filesize, None, &Value::Null);
            Ok(Some(document(origin, &id, &Value::Null, vec![format])))
        }
        Inspection::Limited => Err(SITE_LIMITED.into()),
        Inspection::Protected => Err(PROTECTED_MEDIA.into()),
        Inspection::Unavailable => Ok(None),
    }
}

async fn resolve_formats(
    client: &Client,
    origin: &Url,
    id: &str,
    profile: &Value,
    no_media: &str,
) -> Result<Value, String> {
    let feed = &profile["feedInfo"];
    let candidates = variants(feed);
    if candidates.is_empty() {
        if feed["picInfo"]
            .as_array()
            .is_some_and(|images| !images.is_empty())
        {
            return Err("这条视频号分享是图集。当前视频号下载支持视频作品。".into());
        }
        return Err(no_media.into());
    }
    let mut formats = Vec::new();
    let mut limited = false;
    let mut protected = false;
    for variant in candidates {
        match inspect_mp4(client, &variant.url).await {
            Inspection::Mp4 { url, filesize } => formats.push(mp4_format(
                variant.id,
                &url,
                filesize,
                variant.codec,
                variant.metadata,
            )),
            Inspection::Limited => limited = true,
            Inspection::Protected => protected = true,
            Inspection::Unavailable => {}
        }
    }
    if formats.is_empty() {
        if limited {
            return Err(SITE_LIMITED.into());
        }
        if protected {
            return Err(PROTECTED_MEDIA.into());
        }
        return Err(no_media.into());
    }
    Ok(document(origin, id, profile, formats))
}

fn mp4_format(
    id: &str,
    url: &Url,
    filesize: Option<u64>,
    codec: Option<&str>,
    metadata: &Value,
) -> Value {
    json!({
        "format_id": id, "url": url.as_str(), "protocol": "https", "ext": "mp4",
        "width": dimension(metadata, "width"), "height": dimension(metadata, "height"),
        "vcodec": codec, "filesize": filesize,
        "http_headers": {"Referer": format!("{CHANNELS_ORIGIN}/"), "User-Agent": USER_AGENT},
    })
}

fn document(origin: &Url, id: &str, profile: &Value, formats: Vec<Value>) -> Value {
    let feed = &profile["feedInfo"];
    let title = ["description", "title", "desc"]
        .into_iter()
        .find_map(|key| field(feed, key).and_then(|value| format_label(value, 300)))
        .unwrap_or_else(|| format!("{SOURCE} {}", id.trim_start_matches("wechat-")));
    let author =
        field(&profile["authorInfo"], "nickname").and_then(|value| format_label(value, 240));
    let duration = feed["durationSeconds"]
        .as_f64()
        .filter(|value| *value > 0.0 && *value <= 86_400.0);
    json!({
        "id": id, "title": title, "extractor": "generic", "extractor_key": "Generic",
        "webpage_url": origin.as_str(), "original_url": origin.as_str(), "uploader": author,
        "duration": duration, "formats": formats,
    })
}

async fn local_profile(port: u16, share: &Url) -> Result<Value, String> {
    let response = send_local(port, "/api/channels/parse_sph", Some(share), LOCAL_TIMEOUT).await?;
    check_local_status(response.status())?;
    let bytes = bounded_reply(response).await?;
    serde_json::from_slice(&bytes).map_err(|_| "本机视频号解析服务返回了无法读取的数据。".into())
}

async fn send_local(
    port: u16,
    path: &str,
    share: Option<&Url>,
    timeout: Duration,
) -> Result<Response, String> {
    if port == 0 {
        return Err("视频号解析服务端口应在 1 到 65535 之间。".into());
    }
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|_| "无法启动本机视频号连接")?;
    let mut endpoint = Url::parse(&format!("http://127.0.0.1:{port}{path}"))
        .map_err(|_| "视频号解析服务端口有误")?;
    if let Some(share) = share {
        endpoint
            .query_pairs_mut()
            .append_pair("url", share.as_str());
    }
    client
        .get(endpoint)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                "本机视频号解析服务响应超时。请确认服务正在运行后重试。".into()
            } else {
                "无法连接本机的视频号解析服务。请检查服务是否开启及端口设置。".into()
            }
        })
}

fn check_local_status(status: StatusCode) -> Result<(), String> {
    match status {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(SERVICE_AUTH.into());
        }
        StatusCode::TOO_MANY_REQUESTS => {
            return Err(SERVICE_LIMITED.into());
        }
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED => {
            return Err(
                "此端口上的服务没有视频号分享解析接口。请检查端口或更新视频号下载器。".into(),
            );
        }
        status if !status.is_success() => {
            return Err(format!(
                "本机视频号解析服务返回 HTTP {}。请检查服务配置。",
                status.as_u16()
            ));
        }
        _ => {}
    }
    Ok(())
}

async fn bounded_reply(mut response: Response) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "读取视频号解析结果中断")?
    {
        if bytes.len() + chunk.len() > MAX_REPLY_BYTES {
            return Err("本机视频号解析服务返回的数据超出大小限制。".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn profile(payload: &Value) -> Result<&Value, &'static str> {
    if payload["code"].as_i64() != Some(0) {
        return Err(match payload["code"].as_i64() {
            Some(401 | 403) => SERVICE_AUTH,
            Some(429) => SERVICE_LIMITED,
            _ if matches!(payload["msg"].as_str(), Some("please initialize the client socket connection first" | "no client is available" | "unexpected shared profile response")) => SERVICE_NEEDS_PAGE,
            _ => "本机服务未能解析这条视频号分享链接。请检查作品是否可访问，以及下载器的分享解析授权。",
        });
    }
    feed_profile(
        &payload["data"],
        "视频号返回解析错误。请在微信确认作品仍可访问，再复制分享链接。",
    )?
    .ok_or(NO_MEDIA)
}

fn feed_profile<'a>(
    data: &'a Value,
    rejected: &'static str,
) -> Result<Option<&'a Value>, &'static str> {
    match data["errCode"].as_i64() {
        Some(401 | 403) => return Err("视频号要求授权。请在微信确认作品仍可访问。"),
        Some(429) => return Err(SITE_LIMITED),
        Some(code) if code != 0 => return Err(rejected),
        _ => {}
    }
    let profile = if data["feedInfo"].is_object() {
        data
    } else {
        &data["data"]
    };
    Ok(profile["feedInfo"].is_object().then_some(profile))
}

struct Variant<'a> {
    id: &'static str,
    url: Url,
    codec: Option<&'static str>,
    metadata: &'a Value,
}

fn variants(feed: &Value) -> Vec<Variant<'_>> {
    let mut dedup = HashSet::new();
    [
        ("wx-h264", &feed["h264VideoInfo"], Some("h264")),
        ("wx-hevc", &feed["h265VideoInfo"], Some("hevc")),
        ("wx-mp4", feed, None),
    ]
    .into_iter()
    .filter_map(|(id, metadata, codec)| {
        let url = field(metadata, "videoUrl").and_then(media_url)?;
        dedup.insert(url.as_str().to_owned()).then_some(Variant {
            id,
            url,
            codec,
            metadata,
        })
    })
    .collect()
}

fn media_client(connection: &Connection, site: &str) -> Result<Client, String> {
    let (direct, proxy) = connection.network_for(Some(site));
    let mut builder = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT)
        .timeout(MEDIA_TIMEOUT);
    if direct {
        builder = builder.no_proxy();
    } else if let Some(proxy) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy).map_err(|_| "视频号代理配置无效")?);
    }
    builder.build().map_err(|_| "无法启动视频号媒体连接".into())
}

enum Inspection {
    Mp4 { url: Url, filesize: Option<u64> },
    Limited,
    Protected,
    Unavailable,
}

async fn inspect_mp4(client: &Client, url: &Url) -> Inspection {
    let mut url = url.clone();
    for _ in 0..3 {
        let Ok(response) = client
            .get(url.clone())
            .header(header::RANGE, "bytes=0-31")
            .header(header::REFERER, format!("{CHANNELS_ORIGIN}/"))
            .send()
            .await
        else {
            return Inspection::Unavailable;
        };
        if response.status().is_redirection() {
            let next = response
                .headers()
                .get(header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .and_then(|next| media_url(next.as_str()));
            let Some(next) = next else {
                return Inspection::Unavailable;
            };
            url = next;
            continue;
        }
        return inspect_response(response).await;
    }
    Inspection::Unavailable
}

async fn inspect_response(mut response: Response) -> Inspection {
    if response.status() == StatusCode::TOO_MANY_REQUESTS {
        return Inspection::Limited;
    }
    if !response.status().is_success() {
        return Inspection::Unavailable;
    }
    if response
        .headers()
        .get("x-encflag")
        .is_some_and(|flag| flag.as_bytes() != b"0")
    {
        return Inspection::Protected;
    }
    let length = if response.status() == StatusCode::PARTIAL_CONTENT {
        response
            .headers()
            .get(header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.rsplit_once('/'))
            .and_then(|(_, length)| length.parse::<u64>().ok())
    } else {
        response.content_length()
    };
    let mut start = Vec::new();
    while start.len() < 8 {
        let Ok(Some(chunk)) = response.chunk().await else {
            return Inspection::Unavailable;
        };
        start.extend_from_slice(&chunk[..chunk.len().min(8 - start.len())]);
    }
    if &start[4..8] == b"ftyp" {
        Inspection::Mp4 {
            url: response.url().clone(),
            filesize: length.filter(|size| *size > 0),
        }
    } else {
        Inspection::Unavailable
    }
}

fn dimension(metadata: &Value, field_name: &str) -> Option<u64> {
    metadata[field_name]
        .as_u64()
        .filter(|value| (1..=16_384).contains(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const SHORT: &str = "https://weixin.qq.com/sph/TestShare01";

    async fn respond_once(
        status: &str,
        headers: &str,
        body: Vec<u8>,
    ) -> (u16, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reply = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
            body.len()
        );
        let task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut buffer = [0; 512];
                let read = socket.read(&mut buffer).await.unwrap();
                request.extend_from_slice(&buffer[..read]);
                if read == 0 || request.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            socket.write_all(reply.as_bytes()).await.unwrap();
            let _ = socket.write_all(&body).await;
            String::from_utf8(request).unwrap()
        });
        (port, task)
    }

    #[test]
    fn share_aliases_and_resolver_profile_keep_the_canonical_origin_and_known_hosts() {
        let preview = "https://channels.weixin.qq.com/finder-preview/pages/sph?id=TestShare01";
        assert_eq!(share(preview).unwrap().as_str(), SHORT);
        for foreign in [
            "https://weixin.qq.com.example.test/sph/TestShare01",
            "https://weixin.qq.com/sph/other/TestShare01",
            "http://weixin.qq.com/sph/TestShare01",
            "https://channels.weixin.qq.com/finder-preview/pages/sph?id=TestShare01&id=other",
            "https://mp.weixin.qq.com/s/TestShare01",
        ] {
            assert!(share(foreign).is_none(), "{foreign}");
        }
        let data = json!({"code":0,"data":{"data":{
            "feedInfo":{"description":" 展示标题 ", "durationSeconds":16.0,
                "videoUrl":"https://finder.video.qq.com/full?sig=x%2B",
                "h264VideoInfo":{"videoUrl":"https://finder.video.qq.com/full?sig=x%2B","height":720},
                "h265VideoInfo":{"videoUrl":"https://finder.video.qq.com.example.test/full"}},
            "authorInfo":{"nickname":"作者"}}}});
        let profile = profile(&data).unwrap();
        let formats = variants(&profile["feedInfo"]);
        assert_eq!(formats.len(), 1);
        assert_eq!(formats[0].id, "wx-h264");
        assert_eq!(formats[0].url.query(), Some("sig=x%2B"));
        assert!(media_url("https://someone@finder.video.qq.com/test").is_none());
        assert!(media_url("http://finder.video.qq.com/test").is_none());
        assert!(media_url("https://127.0.0.1:3131/test").is_none());
        let result = document(
            &share(preview).unwrap(),
            "wechat-TestShare01",
            profile,
            vec![json!({"format_id":"wx-h264"})],
        );
        let item = super::super::media_from_json(&result, Some(preview), None).unwrap();
        assert_eq!(item.title, "展示标题");
        assert_eq!(item.source, SOURCE);
        assert_eq!(item.url, SHORT);
        assert_eq!(item.author.as_deref(), Some("作者"));
        assert_eq!(item.duration, Some(16.0));
    }

    #[test]
    fn playback_link_uses_only_site_provided_values_and_keeps_a_stable_media_id() {
        let input = format!("{CHANNELS_ORIGIN}{PLAYBACK_PATH}?token=abc%2B123%3D&eid=export%2Fvideo&entry_scene=0#frag");
        let link = PlaybackLink::parse(&input).unwrap();
        let refreshed = PlaybackLink::parse(&input.replace("abc%2B123%3D", "new-token")).unwrap();
        assert_eq!(link.media_id(), refreshed.media_id());
        let request = link.request(&Client::new()).build().unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(request.url().host_str(), Some("channels.weixin.qq.com"));
        assert_eq!(
            request.url().path(),
            "/finder-preview/api/feed/get_feed_info"
        );
        assert_eq!(request.headers()[header::ORIGIN], CHANNELS_ORIGIN);
        assert_eq!(
            request.headers()[header::REFERER],
            input.trim_end_matches("#frag")
        );
        assert!(!request.headers().contains_key(header::COOKIE));
        assert!(!request.url().as_str().contains("token="));
        let payload: Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            payload,
            json!({"baseReq":{"generalToken":"abc+123="},"exportId":"export/video"})
        );
        for invalid in [
            input.replace("weixin.qq.com", "example.test"),
            input.replace("https:", "http:"),
            input.replace("abc%2B123%3D", ""),
            input.replace("abc%2B123%3D", "token%0A"),
            input.replace("token=", "token=second&token="),
            input.replace("eid=", "other="),
        ] {
            assert!(!is_playback_link(&invalid), "{invalid}");
        }
    }

    #[test]
    fn playback_response_keeps_the_page_as_the_source_and_reports_site_failures() {
        let input = format!("{CHANNELS_ORIGIN}{PLAYBACK_PATH}?eid=export%2Fvideo&token=preview");
        let link = PlaybackLink::parse(&input).unwrap();
        let payload = json!({"errCode":0,"data":{
            "feedInfo":{"description":"网页播放作品","durationSeconds":12},
            "authorInfo":{"nickname":"作者"}
        }});
        let profile = feed_profile(&payload, PLAYBACK_UNAVAILABLE)
            .unwrap()
            .unwrap();
        let document = document(
            &link.url,
            &link.media_id(),
            profile,
            vec![json!({
                "format_id":"wx-h264", "ext":"mp4", "vcodec":"h264",
                "url":"https://finder.video.qq.com/example"
            })],
        );
        let item = super::super::media_from_json(&document, Some(&input), None).unwrap();
        assert_eq!(item.url, input);
        assert_eq!(item.title, "网页播放作品");
        assert_eq!(item.source, SOURCE);
        assert_eq!(item.author.as_deref(), Some("作者"));
        assert_eq!(item.duration, Some(12.0));
        for (code, expected) in [(429, SITE_LIMITED), (5, PLAYBACK_UNAVAILABLE)] {
            assert_eq!(
                feed_profile(
                    &json!({"errCode":code,"errMsg":"private"}),
                    PLAYBACK_UNAVAILABLE
                ),
                Err(expected)
            );
        }
    }

    #[tokio::test]
    async fn asks_only_the_configured_local_service_and_reports_authorization_or_waiting() {
        let source = share(SHORT).unwrap();
        let (port, request) = respond_once(
            "200 OK",
            "Content-Type: application/json\r\n",
            br#"{"code":0,"data":{"feedInfo":{}}}"#.to_vec(),
        )
        .await;
        let data = local_profile(port, &source).await.unwrap();
        assert!(profile(&data).is_ok());
        let request = request.await.unwrap();
        let path = request.split_whitespace().nth(1).unwrap();
        let local = Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap();
        assert_eq!(local.path(), "/api/channels/parse_sph");
        assert_eq!(local.query_pairs().next().unwrap().1, SHORT);
        assert!(!request.to_ascii_lowercase().contains("cookie:"));

        for (status, hint) in [
            ("403 Forbidden", "需要授权"),
            ("429 Too Many Requests", "HTTP 429"),
            ("302 Found", "HTTP 302"),
        ] {
            let (port, server) =
                respond_once(status, "Location: https://example.invalid/\r\n", Vec::new()).await;
            assert!(local_profile(port, &source)
                .await
                .unwrap_err()
                .contains(hint));
            server.await.unwrap();
        }
        let (port, server) = respond_once("200 OK", "", vec![b' '; MAX_REPLY_BYTES + 1]).await;
        assert!(local_profile(port, &source)
            .await
            .unwrap_err()
            .contains("大小限制"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn status_check_distinguishes_ready_inactive_and_older_services() {
        for (status, body, expected) in [
            (
                "200 OK",
                r#"{"code":0,"data":{"statuses":[{"key":"wxchannels:page","available":false},{"key":"wxchannels:sph","available":true}],"available_count":1,"total_count":2}}"#,
                ServiceStatus::Ready,
            ),
            (
                "200 OK",
                r#"{"code":0,"data":[{"key":"wxchannels:sph","available":false}]}"#,
                ServiceStatus::NotReady,
            ),
            (
                "200 OK",
                r#"{"code":8,"data":[{"key":"wxchannels:sph","available":true}]}"#,
                ServiceStatus::Unreported,
            ),
            (
                "200 OK",
                "<html>other service</html>",
                ServiceStatus::Unreported,
            ),
            ("404 Not Found", "", ServiceStatus::Unreported),
        ] {
            let (port, server) = respond_once(status, "", body.as_bytes().to_vec()).await;
            assert_eq!(check_service(port).await.unwrap(), expected);
            let request = server.await.unwrap();
            assert!(request.starts_with("GET /api/scraper/platform/status HTTP/1.1\r\n"));
            assert!(!request.to_ascii_lowercase().contains("cookie:"));
        }

        let (port, server) = respond_once("401 Unauthorized", "", Vec::new()).await;
        assert!(check_service(port).await.unwrap_err().contains("需要授权"));
        server.await.unwrap();
        assert!(check_service(0).await.unwrap_err().contains("端口"));
    }

    #[tokio::test]
    async fn automatic_discovery_requires_the_channels_status_before_sending_a_share() {
        for (body, expected) in [
            (
                r#"{"code":0,"data":{"statuses":[{"key":"wxchannels:sph","available":true}]}}"#,
                Some(true),
            ),
            (
                r#"{"code":0,"data":{"statuses":[{"key":"wxchannels:sph","available":false}]}}"#,
                Some(false),
            ),
            (
                r#"{"code":0,"data":{"statuses":[{"key":"wxchannels:page","available":true}]}}"#,
                None,
            ),
            (r#"<html>unrelated local service</html>"#, None),
        ] {
            let (port, server) = respond_once("200 OK", "", body.as_bytes().to_vec()).await;
            let result = detect_share_port(port).await;
            match expected {
                Some(true) => assert_eq!(result.unwrap(), Some(port)),
                Some(false) => assert_eq!(result.unwrap_err(), SERVICE_NEEDS_PAGE),
                None => assert_eq!(result.unwrap(), None),
            }
            let request = server.await.unwrap();
            assert!(request.starts_with("GET /api/scraper/platform/status HTTP/1.1\r\n"));
            assert!(!request.contains(SHORT));
        }
    }

    #[tokio::test]
    async fn share_trial_explains_rejected_requests_without_exposing_service_messages() {
        for (status, body, expected) in [
            (
                "200 OK",
                json!({"code":400,"msg":"please initialize the client socket connection first"}),
                SERVICE_NEEDS_PAGE,
            ),
            (
                "200 OK",
                json!({"code":500,"msg":"unexpected shared profile response"}),
                SERVICE_NEEDS_PAGE,
            ),
            (
                "200 OK",
                json!({"code":403,"msg":"credential=private-value"}),
                SERVICE_AUTH,
            ),
            (
                "200 OK",
                json!({"code":0,"data":{"errCode":429,"errMsg":"credential=private-value"}}),
                SITE_LIMITED,
            ),
            (
                "200 OK",
                json!({"code":0,"data":{"errCode":12,"errMsg":"credential=private-value","data":{"feedInfo":{}}}}),
                "视频号返回解析错误。请在微信确认作品仍可访问，再复制分享链接。",
            ),
            (
                "200 OK",
                json!({"code":0,"data":{"feedInfo":{"picInfo":[{"url":"https://example.invalid/image"}]}}}),
                "这条视频号分享是图集。当前视频号下载支持视频作品。",
            ),
            (
                "404 Not Found",
                Value::Null,
                "此端口上的服务没有视频号分享解析接口。请检查端口或更新视频号下载器。",
            ),
        ] {
            let (port, server) = respond_once(status, "", serde_json::to_vec(&body).unwrap()).await;
            let connection = Connection {
                wechat_channels_port: Some(port),
                ..Default::default()
            };
            assert_eq!(
                test_share(SHORT, &connection).await.err().as_deref(),
                Some(expected)
            );
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn trial_share_validates_the_link_and_uses_the_draft_port_without_claiming_empty_results()
    {
        let (port, server) = respond_once(
            "200 OK",
            "",
            br#"{"code":0,"data":{"feedInfo":{},"authorInfo":{}}}"#.to_vec(),
        )
        .await;
        let connection = Connection {
            wechat_channels_port: Some(port),
            ..Default::default()
        };
        assert!(
            test_share("https://example.test/sph/TestShare01", &connection)
                .await
                .err()
                .unwrap()
                .contains("微信视频号分享链接")
        );
        assert_eq!(
            test_share(SHORT, &connection).await.err().as_deref(),
            Some(NO_MEDIA)
        );
        let request = server.await.unwrap();
        assert!(request.starts_with("GET /api/channels/parse_sph?url="));
        assert!(test_share(SHORT, &Connection::default())
            .await
            .err()
            .unwrap()
            .contains("端口"));
    }

    #[tokio::test]
    async fn only_a_playable_mp4_prefix_is_accepted_and_encrypted_variants_are_ignored() {
        let client = Client::builder().no_proxy().build().unwrap();
        for (status, flags, body, expected) in [
            (
                "206 Partial Content",
                "x-encflag: 0\r\nContent-Range: bytes 0-7/64\r\n",
                b"\0\0\x00\x18ftyp".as_slice(),
                true,
            ),
            (
                "200 OK",
                "x-encflag: 1\r\n",
                b"\0\0\x00\x18ftyp".as_slice(),
                false,
            ),
            ("200 OK", "", b"<html>login</html>".as_slice(), false),
            ("200 OK", "", b"ftyp".as_slice(), false),
        ] {
            let (port, server) = respond_once(status, flags, body.to_vec()).await;
            let response = client
                .get(format!("http://127.0.0.1:{port}/fixture"))
                .send()
                .await
                .unwrap();
            let result = inspect_response(response).await;
            assert_eq!(
                matches!(
                    result,
                    Inspection::Mp4 {
                        filesize: Some(64),
                        ..
                    }
                ),
                expected
            );
            if flags.starts_with("x-encflag: 1") {
                assert!(matches!(result, Inspection::Protected));
            } else if !expected {
                assert!(matches!(result, Inspection::Unavailable));
            }
            server.await.unwrap();
        }
    }

    #[test]
    fn direct_mp4_keeps_the_pasted_link_and_uses_the_verified_media_address() {
        let source =
            direct_media_url("https://finder.video.qq.com/example?signature=example").unwrap();
        let target = Url::parse("https://other.video.qq.com/example?signature=fresh").unwrap();
        let result = direct_document(
            &source,
            Inspection::Mp4 {
                url: target.clone(),
                filesize: Some(1024),
            },
        )
        .unwrap()
        .unwrap();
        let item = super::super::media_from_json(&result, Some(source.as_str()), None).unwrap();
        assert_eq!(item.source, SOURCE);
        assert_eq!(item.url, source.as_str());
        assert_eq!(item.formats[0].extension, "mp4");
        assert_eq!(result["formats"][0]["url"], target.as_str());
        assert_eq!(
            result["formats"][0]["http_headers"]["Referer"],
            format!("{CHANNELS_ORIGIN}/")
        );
        assert_eq!(
            direct_document(&source, Inspection::Protected).unwrap_err(),
            PROTECTED_MEDIA
        );
        assert!(direct_document(&source, Inspection::Unavailable)
            .unwrap()
            .is_none());
        assert!(direct_media_url("https://finder.video.qq.com.evil.test/example").is_none());
    }

    #[tokio::test]
    #[ignore = "requires the bundled yt-dlp and local media fixture"]
    async fn bundled_engine_previews_and_downloads_prepared_wechat_media() {
        let fixture = std::env::var("QD_TEST_BASE_URL").unwrap() + "/fixture.mp4";
        let scratch = tempfile::tempdir().unwrap();
        let profile =
            json!({"feedInfo":{"description":"视频号测试作品"},"authorInfo":{"nickname":"作者"}});
        let link = PlaybackLink::parse(&format!(
            "{CHANNELS_ORIGIN}{PLAYBACK_PATH}?eid=export%2Ffixture&token=preview"
        ))
        .unwrap();
        let info = document(
            &link.url,
            &link.media_id(),
            &profile,
            vec![json!({
                "url":fixture, "format_id":"wx-h264", "protocol":"http", "ext":"mp4", "height":360, "vcodec":"h264",
                "http_headers":{"Referer": format!("{CHANNELS_ORIGIN}/"), "User-Agent":USER_AGENT}
            })],
        );
        let resources = std::path::PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = super::super::Tools::discover(&resources, scratch.path().join("cache"));
        let prepared = Connection {
            direct: true,
            ..Default::default()
        }
        .prepare(None)
        .unwrap();

        let (mut preview, _cache) = tools.command(&prepared).await.unwrap();
        let _input = super::super::load_media_document(&mut preview, &info, SOURCE).unwrap();
        let output = preview
            .args([
                "-f",
                "bv*+ba/b",
                "--simulate",
                "--print",
                "%(title)s/%(format_id)s",
            ])
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "视频号测试作品/wx-h264"
        );

        let (mut download, _cache) = tools.command(&prepared).await.unwrap();
        let _input = super::super::load_media_document(&mut download, &info, SOURCE).unwrap();
        let file = scratch.path().join("clip.mp4");
        let output = download
            .args(["-f", "bv*+ba/b", "-o"])
            .arg(&file)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let data = std::fs::read(file).unwrap();
        assert_eq!(&data[4..8], b"ftyp");
        assert!(data.len() > 20_000);
    }
}
