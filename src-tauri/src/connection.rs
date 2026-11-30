use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    fs::{self, File},
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
};
use tempfile::TempDir;
use url::Url;

use crate::{
    extractor_arguments::{self, YoutubeMetadataLanguage, YOUTUBE_SITE},
    site_limits::site_for_url,
};

pub(crate) const DOUYIN_SITE: &str = "douyin.com";
const MAX_LOGIN_FILE_BYTES: u64 = 16 * 1024 * 1024;
const NETRC_PARSE_HINT: &str =
    "无法解析账号文件（.netrc）。请检查文件格式，或在网站登录设置里更换文件。";
const MAX_SPEED_KIB: u32 = 1024 * 1024;
const MAX_HTTP_CHUNK_KIB: u32 = 1024 * 1024;
const MAX_RETRIES: u32 = 20;
const DEFAULT_EXTRACTOR_RETRIES: u32 = 1;
const MAX_FRAGMENT_CONCURRENCY: u32 = 16;
pub(crate) const DEFAULT_SOCKET_TIMEOUT: u32 = 15;
const MAX_SOCKET_TIMEOUT: u32 = 300;
const MAX_RETRY_DELAY: u32 = 120;
const MAX_DOWNLOAD_DELAY: u32 = 120;
const THROTTLED_RATE_CONFLICT: &str = "低速恢复阈值必须低于生效的下载限速";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SpeedLimit {
    Unlimited,
    KibPerSecond(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum RetryDelay {
    Fixed {
        seconds: u32,
    },
    Linear {
        initial_seconds: u32,
        max_seconds: u32,
        step_seconds: u32,
    },
    Exponential {
        initial_seconds: u32,
        max_seconds: u32,
    },
}

impl RetryDelay {
    fn is_valid(self) -> bool {
        match self {
            Self::Fixed { seconds } => seconds <= MAX_RETRY_DELAY,
            Self::Linear {
                initial_seconds,
                max_seconds,
                step_seconds,
            } => {
                initial_seconds <= max_seconds
                    && max_seconds <= MAX_RETRY_DELAY
                    && (1..=MAX_RETRY_DELAY).contains(&step_seconds)
            }
            Self::Exponential {
                initial_seconds,
                max_seconds,
            } => (1..=max_seconds).contains(&initial_seconds) && max_seconds <= MAX_RETRY_DELAY,
        }
    }

    fn expression(self) -> String {
        match self {
            Self::Fixed { seconds } => seconds.to_string(),
            Self::Linear {
                initial_seconds,
                max_seconds,
                step_seconds,
            } => format!("linear={initial_seconds}:{max_seconds}:{step_seconds}"),
            Self::Exponential {
                initial_seconds,
                max_seconds,
            } => format!("exp={initial_seconds}:{max_seconds}:2"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExtractorRetry {
    pub count: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delay: Option<RetryDelay>,
}

impl ExtractorRetry {
    fn validate(self) -> Result<(), String> {
        if self.count > MAX_RETRIES {
            return Err("解析重试次数须在 0 到 20 之间".into());
        }
        if self.delay.is_some_and(|delay| !delay.is_valid()) {
            return Err("解析重试等待须在 0 到 120 秒之间，起始值和步长须有效".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FragmentPolicy {
    Skip,
    Abort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HlsDownloader {
    Native,
    Ffmpeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadDelay {
    pub min_seconds: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_seconds: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DownloadTransfer {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_limit: Option<SpeedLimit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extractor_retry: Option<ExtractorRetry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_concurrency: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socket_timeout_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_retry_delay: Option<RetryDelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_retry_delay: Option<RetryDelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_access_retries: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_access_retry_delay: Option<RetryDelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_chunk_size_kib: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_connections: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fragment_policy: Option<FragmentPolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hls_downloader: Option<HlsDownloader>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keep_fragments: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extractor_request_delay_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_delay: Option<DownloadDelay>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_delay_seconds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub throttled_rate_kib: Option<u32>,
}

impl DownloadTransfer {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(retry) = self.extractor_retry {
            retry.validate()?;
        }
        if self
            .http_connections
            .is_some_and(|connections| !(2..=8).contains(&connections))
        {
            return Err("多连接下载须选择 2 到 8 条连接".into());
        }
        if self
            .socket_timeout_seconds
            .is_some_and(|seconds| !(1..=MAX_SOCKET_TIMEOUT).contains(&seconds))
        {
            return Err("请求超时须在 1 到 300 秒之间".into());
        }
        if self
            .file_access_retries
            .is_some_and(|count| count > MAX_RETRIES)
        {
            return Err("文件访问重试次数须在 0 到 20 之间".into());
        }
        if self
            .http_chunk_size_kib
            .is_some_and(|size| !(1..=MAX_HTTP_CHUNK_KIB).contains(&size))
        {
            return Err("HTTP 分块大小须在 1 到 1048576 KiB 之间".into());
        }
        if [
            self.http_retry_delay,
            self.fragment_retry_delay,
            self.file_access_retry_delay,
        ]
        .into_iter()
        .flatten()
        .any(|delay| !delay.is_valid())
        {
            return Err(
                "重试间隔须在 0 到 120 秒之间，起始值不能超过上限，递增步长和指数退避的初始值至少为 1 秒".into(),
            );
        }
        if [
            self.extractor_request_delay_seconds,
            self.subtitle_delay_seconds,
        ]
        .into_iter()
        .flatten()
        .any(|seconds| seconds > MAX_DOWNLOAD_DELAY)
        {
            return Err("解析请求或字幕等待须在 0 到 120 秒之间".into());
        }
        if self.download_delay.is_some_and(|delay| {
            delay.min_seconds > MAX_DOWNLOAD_DELAY
                || delay
                    .max_seconds
                    .is_some_and(|max| !(delay.min_seconds..=MAX_DOWNLOAD_DELAY).contains(&max))
        }) {
            return Err("媒体下载等待须在 0 到 120 秒之间，最长等待不能小于最短等待".into());
        }
        if self
            .throttled_rate_kib
            .is_some_and(|rate| !(1..=MAX_SPEED_KIB).contains(&rate))
        {
            return Err("低速恢复阈值须在 1 到 1048576 KiB/s 之间".into());
        }
        let speed_limit = match self.speed_limit {
            Some(SpeedLimit::KibPerSecond(limit)) => Some(limit),
            _ => None,
        };
        validate_transfer_limits(
            self.retries,
            self.fragment_retries,
            self.fragment_concurrency,
            speed_limit,
        )?;
        if self.has_throttled_rate_conflict(speed_limit) {
            return Err(THROTTLED_RATE_CONFLICT.into());
        }
        Ok(())
    }

    fn has_throttled_rate_conflict(&self, speed_limit: Option<u32>) -> bool {
        self.throttled_rate_kib
            .zip(speed_limit)
            .is_some_and(|(rate, limit)| rate >= limit)
    }
}

fn validate_transfer_limits(
    retries: Option<u32>,
    fragment_retries: Option<u32>,
    fragment_concurrency: Option<u32>,
    speed_limit_kib: Option<u32>,
) -> Result<(), String> {
    if retries.is_some_and(|count| count > MAX_RETRIES) {
        return Err("重试次数须在 0 到 20 之间".into());
    }
    if fragment_retries.is_some_and(|count| count > MAX_RETRIES) {
        return Err("分片重试次数须在 0 到 20 之间".into());
    }
    if fragment_concurrency.is_some_and(|count| !(1..=MAX_FRAGMENT_CONCURRENCY).contains(&count)) {
        return Err("分片并发数须在 1 到 16 之间".into());
    }
    if speed_limit_kib.is_some_and(|limit| !(1..=MAX_SPEED_KIB).contains(&limit)) {
        return Err("限速须在 1 到 1048576 KiB/s 之间".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CookieBrowser {
    Chrome,
    Chromium,
    Edge,
    Firefox,
    Brave,
    Safari,
    Opera,
    Vivaldi,
    Whale,
}

impl CookieBrowser {
    fn name(self) -> &'static str {
        match self {
            Self::Chrome => "chrome",
            Self::Chromium => "chromium",
            Self::Edge => "edge",
            Self::Firefox => "firefox",
            Self::Brave => "brave",
            Self::Safari => "safari",
            Self::Opera => "opera",
            Self::Vivaldi => "vivaldi",
            Self::Whale => "whale",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum SiteLogin {
    Anonymous,
    Browser {
        browser: CookieBrowser,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
    },
    File {
        path: String,
    },
    Netrc {
        path: String,
    },
}

impl SiteLogin {
    fn credentials(
        &self,
    ) -> (
        Option<CookieBrowser>,
        Option<&str>,
        Option<(LoginFile, &str)>,
    ) {
        match self {
            Self::Anonymous => (None, None, None),
            Self::Browser { browser, profile } => (Some(*browser), profile.as_deref(), None),
            Self::File { path } => (None, None, Some((LoginFile::Cookies, path))),
            Self::Netrc { path } => (None, None, Some((LoginFile::Netrc, path))),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LoginFile {
    Cookies,
    Netrc,
}

impl LoginFile {
    fn name(self) -> &'static str {
        match self {
            Self::Cookies => "cookies.txt",
            Self::Netrc => "account.netrc",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cookies => "Cookies 文件",
            Self::Netrc => "账号文件（.netrc）",
        }
    }
}

struct LoginFileCopy {
    directory: TempDir,
    kind: LoginFile,
}

impl LoginFileCopy {
    fn path(&self) -> PathBuf {
        self.directory.path().join(self.kind.name())
    }
}

pub(crate) fn login_site(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.starts_with(['/', '\\']) {
        return None;
    }
    if value.contains("://") {
        site_for_url(value)
    } else {
        site_for_url(&format!("https://{value}"))
    }
    .filter(|site| !site.is_empty())
}

pub(crate) fn canonical_site(site: &str) -> bool {
    ["https", "http"]
        .into_iter()
        .any(|scheme| site_for_url(&format!("{scheme}://{site}")).as_deref() == Some(site))
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
pub enum SiteNetwork {
    System,
    Direct,
    Proxy { url: String },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum WebsiteSetting {
    Login { value: Option<SiteLogin> },
    Network { value: Option<SiteNetwork> },
}

impl WebsiteSetting {
    pub(crate) fn recovery_kind(&self) -> crate::diagnostics::WebsiteRecovery {
        use crate::diagnostics::WebsiteRecovery;
        match self {
            Self::Login { .. } => WebsiteRecovery::Login,
            Self::Network { .. } => WebsiteRecovery::Network,
        }
    }

    pub(crate) fn apply(self, connection: &mut Connection, site: String) {
        match self {
            Self::Login { value: Some(login) } => {
                connection.site_logins.insert(site, login);
            }
            Self::Login { value: None } => {
                connection.site_logins.remove(&site);
            }
            Self::Network {
                value: Some(network),
            } => {
                connection.site_networks.insert(site, network);
            }
            Self::Network { value: None } => {
                connection.site_networks.remove(&site);
            }
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SiteRequestHeaders {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
}

impl SiteRequestHeaders {
    fn values(&self) -> Result<[(&'static str, Option<String>); 2], String> {
        let referer = self
            .referer
            .as_deref()
            .map(|raw| {
                let message =
                    "来源页地址须为有效的 HTTP 或 HTTPS 网址，最多 2048 字节，不含账号或密码。";
                if raw.len() > 2048 || raw.chars().any(char::is_control) {
                    return Err(message);
                }
                let mut url = Url::parse(raw.trim()).map_err(|_| message)?;
                if !matches!(url.scheme(), "https" | "http")
                    || url.host_str().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(message);
                }
                url.set_fragment(None);
                if url.as_str().len() > 2048 {
                    return Err(message);
                }
                Ok(String::from(url))
            })
            .transpose()?;
        let user_agent = self
            .user_agent
            .as_deref()
            .map(|raw| {
                if raw.len() > 512
                    || raw.trim().is_empty()
                    || !raw.bytes().all(|byte| (b' '..=b'~').contains(&byte))
                {
                    return Err("User-Agent 须为最多 512 个可打印的 ASCII 字符。");
                }
                Ok(raw.trim().to_owned())
            })
            .transpose()?;
        Ok([("Referer", referer), ("User-Agent", user_agent)])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IpFamily {
    #[default]
    Automatic,
    Ipv4,
    Ipv6,
}

impl IpFamily {
    fn is_automatic(&self) -> bool {
        *self == Self::Automatic
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Connection {
    pub proxy: Option<String>,
    pub direct: bool,
    #[serde(skip_serializing_if = "IpFamily::is_automatic")]
    pub ip_family: IpFamily,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_address: Option<String>,
    pub cookie_browser: Option<CookieBrowser>,
    pub cookie_profile: Option<String>,
    pub cookie_file: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_logins: BTreeMap<String, SiteLogin>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_networks: BTreeMap<String, SiteNetwork>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_download_limits: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_request_headers: BTreeMap<String, SiteRequestHeaders>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extractor_retry: Option<ExtractorRetry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_extractor_retries: BTreeMap<String, ExtractorRetry>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub site_extractor_arguments: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub youtube_metadata_language: Option<YoutubeMetadataLanguage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wechat_channels_port: Option<u16>,
    pub retries: u32,
    pub auto_retry_downloads: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub disable_extractor_cache: bool,
    pub fragment_concurrency: u32,
    pub speed_limit_kib: Option<u32>,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            proxy: None,
            direct: false,
            ip_family: IpFamily::Automatic,
            source_address: None,
            cookie_browser: None,
            cookie_profile: None,
            cookie_file: None,
            site_logins: BTreeMap::new(),
            site_networks: BTreeMap::new(),
            site_download_limits: BTreeMap::new(),
            site_request_headers: BTreeMap::new(),
            extractor_retry: None,
            site_extractor_retries: BTreeMap::new(),
            site_extractor_arguments: BTreeMap::new(),
            youtube_metadata_language: None,
            wechat_channels_port: None,
            retries: 2,
            auto_retry_downloads: true,
            disable_extractor_cache: false,
            fragment_concurrency: 1,
            speed_limit_kib: None,
        }
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Connection")
            .field("has_proxy", &self.proxy.is_some())
            .field("direct", &self.direct)
            .field("ip_family", &self.ip_family)
            .field("has_source_address", &self.source_address.is_some())
            .field("cookie_browser", &self.cookie_browser)
            .field("has_cookie_profile", &self.cookie_profile.is_some())
            .field("has_cookie_file", &self.cookie_file.is_some())
            .field("site_login_count", &self.site_logins.len())
            .field("site_network_count", &self.site_networks.len())
            .field(
                "site_download_limit_count",
                &self.site_download_limits.len(),
            )
            .field(
                "site_request_header_count",
                &self.site_request_headers.len(),
            )
            .field("extractor_retry", &self.extractor_retry)
            .field(
                "site_extractor_retry_count",
                &self.site_extractor_retries.len(),
            )
            .field(
                "site_extractor_argument_count",
                &self.site_extractor_arguments.len(),
            )
            .field("youtube_metadata_language", &self.youtube_metadata_language)
            .field("retries", &self.retries)
            .field("auto_retry_downloads", &self.auto_retry_downloads)
            .field("disable_extractor_cache", &self.disable_extractor_cache)
            .field("fragment_concurrency", &self.fragment_concurrency)
            .field("speed_limit_kib", &self.speed_limit_kib)
            .finish()
    }
}

pub struct PreparedConnection {
    args: Vec<OsString>,
    login_copy: Option<LoginFileCopy>,
    extractor_secrets: Vec<String>,
    disable_extractor_cache: bool,
    pub(crate) video_password: Option<String>,
}

impl PreparedConnection {
    pub fn args(&self) -> &[OsString] {
        &self.args
    }

    pub(crate) fn uses_cache(&self) -> bool {
        !self.disable_extractor_cache
    }

    pub(crate) fn bypass_cache(&mut self) {
        self.disable_extractor_cache = true;
    }

    pub(crate) fn netrc_parse_hint(&self, message: &str) -> Option<&'static str> {
        (self
            .login_copy
            .as_ref()
            .is_some_and(|file| file.kind == LoginFile::Netrc)
            && message.contains("Failed to parse .netrc:"))
        .then_some(NETRC_PARSE_HINT)
    }

    pub fn redact(&self, text: &str) -> String {
        if let Some(hint) = self.netrc_parse_hint(text) {
            return hint.into();
        }
        let mut text = text.to_owned();
        if let Some(password) = &self.video_password {
            text = text.replace(password, "[作品密码]");
        }
        for secret in &self.extractor_secrets {
            text = text.replace(secret, "[解析凭据]");
        }
        let Some(file) = &self.login_copy else {
            return text;
        };
        let path = file.path();
        let path = path.to_string_lossy();
        let text = text.replace(path.as_ref(), file.kind.label());
        if cfg!(windows) {
            return text.replace(&path.replace('\\', "\\\\"), file.kind.label());
        }
        text
    }
}

impl Connection {
    fn extractor_arguments_for(&self, site: Option<&str>) -> &str {
        let Some(site) = site else {
            return "";
        };
        self.site_extractor_arguments
            .get(site)
            .or_else(|| {
                (site == "space.bilibili.com")
                    .then(|| self.site_extractor_arguments.get("bilibili.com"))
                    .flatten()
            })
            .map_or("", String::as_str)
    }

    pub(crate) fn network_for(&self, site: Option<&str>) -> (bool, Option<&str>) {
        match site.and_then(|site| self.site_networks.get(site)) {
            Some(SiteNetwork::System) => (false, None),
            Some(SiteNetwork::Direct) => (true, None),
            Some(SiteNetwork::Proxy { url }) => (false, Some(url.trim())),
            None => (self.direct, self.proxy.as_deref().map(str::trim)),
        }
    }

    pub(crate) fn allows_douyin_guest(&self) -> bool {
        self.network_for(Some(DOUYIN_SITE)).1.is_none()
            && self
                .site_request_headers
                .get(DOUYIN_SITE)
                .is_none_or(|headers| headers.referer.is_none() && headers.user_agent.is_none())
            && self
                .extractor_arguments_for(Some(DOUYIN_SITE))
                .lines()
                .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
            && self.source_address.is_none()
            && self.ip_family == IpFamily::Automatic
            && match self.site_logins.get(DOUYIN_SITE) {
                Some(SiteLogin::Anonymous) => true,
                Some(_) => false,
                None => self.cookie_browser.is_none() && self.cookie_file.is_none(),
            }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.wechat_channels_port == Some(0) {
            return Err("视频号解析服务端口应在 1 到 65535 之间。".into());
        }
        if self.direct && self.proxy.is_some() {
            return Err("请选择直连或自定义代理".into());
        }
        if let Some(proxy) = &self.proxy {
            validate_proxy(proxy)?;
        }
        self.source_ip()?;
        validate_login(
            self.cookie_browser,
            self.cookie_profile.as_deref(),
            self.cookie_file
                .as_deref()
                .map(|path| (LoginFile::Cookies, path)),
        )?;
        for (site, login) in &self.site_logins {
            if !canonical_site(site) {
                return Err("网站登录配置包含无效的网站地址".into());
            }
            let (browser, profile, file) = login.credentials();
            validate_login(browser, profile, file)
                .map_err(|message| format!("{site}。{message}"))?;
        }
        for (site, network) in &self.site_networks {
            if !canonical_site(site) {
                return Err("网站连接配置包含无效的网站地址".into());
            }
            if let SiteNetwork::Proxy { url } = network {
                validate_proxy(url).map_err(|message| format!("{site}。{message}"))?;
            }
        }
        for (site, limit) in &self.site_download_limits {
            if !canonical_site(site) || !(1..=4).contains(limit) {
                return Err("网站同时下载上限须为 1 到 4 项，且网站地址须有效。".into());
            }
        }
        for (site, headers) in &self.site_request_headers {
            if !canonical_site(site) {
                return Err("站点请求头配置包含无效的网站地址".into());
            }
            headers
                .values()
                .map_err(|detail| format!("{site}。{detail}"))?;
        }
        if let Some(retry) = self.extractor_retry {
            retry.validate()?;
        }
        for (site, retry) in &self.site_extractor_retries {
            if !canonical_site(site) {
                return Err("站点解析重试配置包含无效的网站地址".into());
            }
            retry
                .validate()
                .map_err(|message| format!("{site}。{message}"))?;
        }
        for (site, arguments) in &self.site_extractor_arguments {
            if !canonical_site(site) {
                return Err("站点解析参数包含无效的网站地址".into());
            }
            extractor_arguments::validate(arguments)
                .map_err(|detail| format!("{site}。{detail}"))?;
        }
        validate_transfer_limits(
            Some(self.retries),
            None,
            Some(self.fragment_concurrency),
            self.speed_limit_kib,
        )
    }

    pub fn prepare(&self, site: Option<&str>) -> Result<PreparedConnection, String> {
        self.prepare_for_download(&DownloadTransfer::default(), site)
    }

    fn source_ip(&self) -> Result<Option<IpAddr>, String> {
        let Some(source) = self
            .source_address
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            return Ok(None);
        };
        let ip = source
            .parse::<IpAddr>()
            .map_err(|_| "请填写本机的 IPv4 或 IPv6 地址，不含端口、网段或接口名".to_owned())?;
        if matches!(
            (self.ip_family, ip),
            (IpFamily::Ipv4, IpAddr::V6(_)) | (IpFamily::Ipv6, IpAddr::V4(_))
        ) {
            return Err("绑定的本机 IP 与所选 IP 版本不一致".into());
        }
        Ok(Some(ip))
    }

    pub fn validate_download_speed(&self, transfer: &DownloadTransfer) -> Result<(), String> {
        if transfer.has_throttled_rate_conflict(self.effective_speed_limit(transfer)) {
            return Err(THROTTLED_RATE_CONFLICT.into());
        }
        Ok(())
    }

    fn effective_speed_limit(&self, transfer: &DownloadTransfer) -> Option<u32> {
        match transfer.speed_limit {
            None => self.speed_limit_kib,
            Some(SpeedLimit::Unlimited) => None,
            Some(SpeedLimit::KibPerSecond(limit)) => Some(limit),
        }
    }

    pub fn prepare_for_download(
        &self,
        transfer: &DownloadTransfer,
        site: Option<&str>,
    ) -> Result<PreparedConnection, String> {
        self.validate()?;
        transfer.validate()?;
        self.validate_download_speed(transfer)?;
        let extractor_retry = transfer
            .extractor_retry
            .or_else(|| site.and_then(|site| self.site_extractor_retries.get(site).copied()))
            .or(self.extractor_retry)
            .unwrap_or(ExtractorRetry {
                count: DEFAULT_EXTRACTOR_RETRIES,
                delay: None,
            });
        let mut args: Vec<OsString> = vec![
            "--extractor-retries".into(),
            extractor_retry.count.to_string().into(),
            "--socket-timeout".into(),
            transfer
                .socket_timeout_seconds
                .unwrap_or(DEFAULT_SOCKET_TIMEOUT)
                .to_string()
                .into(),
            "--retries".into(),
            transfer.retries.unwrap_or(self.retries).to_string().into(),
            "--fragment-retries".into(),
            transfer
                .fragment_retries
                .unwrap_or(self.retries)
                .to_string()
                .into(),
            "--concurrent-fragments".into(),
            transfer
                .fragment_concurrency
                .unwrap_or(self.fragment_concurrency)
                .to_string()
                .into(),
        ];
        let language = self
            .youtube_metadata_language
            .filter(|_| site == Some(YOUTUBE_SITE));
        let extraction =
            extractor_arguments::prepare(self.extractor_arguments_for(site), language)?;
        for argument in extraction.args {
            args.extend(["--extractor-args".into(), argument.into()]);
        }
        if let Some(headers) = site.and_then(|site| self.site_request_headers.get(site)) {
            for (name, value) in headers.values()? {
                if let Some(value) = value {
                    args.push(format!("--add-headers={name}:{value}").into());
                }
            }
        }
        // All three yt-dlp options set the same source_address internally.
        // A concrete address already selects the matching socket family.
        if let Some(ip) = self.source_ip()? {
            args.extend(["--source-address".into(), ip.to_string().into()]);
        } else {
            match self.ip_family {
                IpFamily::Automatic => {}
                IpFamily::Ipv4 => args.push("--force-ipv4".into()),
                IpFamily::Ipv6 => args.push("--force-ipv6".into()),
            }
        }
        let (direct, proxy) = self.network_for(site);
        if direct {
            args.extend([OsString::from("--proxy"), OsString::new()]);
        } else if let Some(proxy) = proxy {
            args.extend(["--proxy".into(), proxy.into()]);
        }
        if let Some(limit) = self.effective_speed_limit(transfer) {
            args.extend(["--limit-rate".into(), format!("{limit}K").into()]);
        }
        for (flag, seconds) in [
            ("--sleep-requests", transfer.extractor_request_delay_seconds),
            ("--sleep-subtitles", transfer.subtitle_delay_seconds),
            (
                "--sleep-interval",
                transfer.download_delay.map(|delay| delay.min_seconds),
            ),
            (
                "--max-sleep-interval",
                transfer.download_delay.and_then(|delay| delay.max_seconds),
            ),
        ] {
            if let Some(seconds) = seconds {
                args.extend([flag.into(), seconds.to_string().into()]);
            }
        }
        if let Some(rate) = transfer.throttled_rate_kib {
            args.extend(["--throttled-rate".into(), format!("{rate}K").into()]);
        }
        if let Some(size) = transfer.http_chunk_size_kib {
            args.extend(["--http-chunk-size".into(), format!("{size}K").into()]);
        }
        if let Some(count) = transfer.file_access_retries {
            args.extend(["--file-access-retries".into(), count.to_string().into()]);
        }
        for (scope, delay) in [
            ("http", transfer.http_retry_delay),
            ("fragment", transfer.fragment_retry_delay),
            ("file_access", transfer.file_access_retry_delay),
            (
                "extractor",
                extractor_retry.delay.filter(|_| extractor_retry.count > 0),
            ),
        ] {
            if let Some(delay) = delay {
                args.extend([
                    "--retry-sleep".into(),
                    format!("{scope}:{}", delay.expression()).into(),
                ]);
            }
        }
        if let Some(policy) = transfer.fragment_policy {
            args.push(
                match policy {
                    FragmentPolicy::Skip => "--skip-unavailable-fragments",
                    FragmentPolicy::Abort => "--abort-on-unavailable-fragments",
                }
                .into(),
            );
        }
        if let Some(downloader) = transfer.hls_downloader {
            let downloader = match downloader {
                HlsDownloader::Native => "m3u8:native",
                HlsDownloader::Ffmpeg => "m3u8:ffmpeg",
            };
            args.extend(["--downloader".into(), downloader.into()]);
        }
        let override_login = site.and_then(|site| {
            self.site_logins.get(site).or_else(|| {
                if site == "space.bilibili.com" {
                    self.site_logins.get("bilibili.com")
                } else {
                    None
                }
            })
        });
        let (browser, profile, file) = override_login.map_or(
            (
                self.cookie_browser,
                self.cookie_profile.as_deref(),
                self.cookie_file
                    .as_deref()
                    .map(|path| (LoginFile::Cookies, path)),
            ),
            SiteLogin::credentials,
        );
        if let Some(browser) = browser {
            let selection = match profile {
                Some(profile) => format!("{}:{}", browser.name(), profile.trim()),
                None => browser.name().to_owned(),
            };
            args.extend(["--cookies-from-browser".into(), selection.into()]);
        }
        let login_copy = file
            .map(|(kind, path)| {
                copy_login_file(kind, path).map_err(|message| {
                    format!(
                        "{message}。可在「设置 → 网络与登录」更换此网站的 {}。",
                        kind.label()
                    )
                })
            })
            .transpose()?;
        if let Some(copy) = &login_copy {
            let path = copy.path().into_os_string();
            match copy.kind {
                LoginFile::Cookies => args.extend(["--cookies".into(), path]),
                LoginFile::Netrc => {
                    args.extend(["--netrc".into(), "--netrc-location".into(), path])
                }
            }
        }
        Ok(PreparedConnection {
            args,
            login_copy,
            extractor_secrets: extraction.secrets,
            disable_extractor_cache: self.disable_extractor_cache,
            video_password: None,
        })
    }
}

fn validate_login(
    browser: Option<CookieBrowser>,
    profile: Option<&str>,
    file: Option<(LoginFile, &str)>,
) -> Result<(), String> {
    if file.is_some() && browser.is_some() {
        return Err("请选择浏览器登录状态或 Cookies 文件".into());
    }
    if let Some((kind, path)) = file {
        if !Path::new(path).is_absolute() {
            return Err(format!("请选择本机的 {}", kind.label()));
        }
    }
    if browser == Some(CookieBrowser::Safari) && !cfg!(target_os = "macos") {
        return Err("Safari 登录状态只可在 macOS 上读取".into());
    }
    if let Some(profile) = profile {
        if browser.is_none() || browser == Some(CookieBrowser::Safari) {
            return Err("当前浏览器不支持填写配置名称".into());
        }
        let profile = profile.trim();
        if profile.is_empty()
            || matches!(profile, "." | "..")
            || !profile
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
            || profile.len() > 255
        {
            return Err("请填写浏览器配置文件夹名称，例如 Default 或 Profile 1".into());
        }
    }
    Ok(())
}

fn validate_proxy(value: &str) -> Result<(), String> {
    let value = value.trim();
    let invalid = || "请输入无用户名和密码的 HTTP、HTTPS 或 SOCKS 代理地址".to_owned();
    let proxy = Url::parse(value).map_err(|_| invalid())?;
    if !value.contains("://")
        || value.contains('@')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
        || !matches!(
            proxy.scheme(),
            "http" | "https" | "socks4" | "socks5" | "socks5h"
        )
        || proxy.host_str().is_none()
        || !proxy.username().is_empty()
        || proxy.password().is_some()
        || !matches!(proxy.path(), "" | "/")
        || proxy.query().is_some()
        || proxy.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(())
}

fn copy_login_file(kind: LoginFile, path: &str) -> Result<LoginFileCopy, String> {
    let path = Path::new(path);
    let label = kind.label();
    let invalid_source = || format!("无法读取所选的 {label}，请重新选择");
    let invalid_size = || format!("请选择不超过 16 MB 的纯文本 {label}");
    if !path.is_file() {
        return Err(invalid_source());
    }
    let file = File::open(path).map_err(|_| invalid_source())?;
    let metadata = file.metadata().map_err(|_| invalid_source())?;
    if !metadata.is_file() || metadata.len() > MAX_LOGIN_FILE_BYTES {
        return Err(invalid_size());
    }
    let mut contents = Vec::new();
    file.take(MAX_LOGIN_FILE_BYTES + 1)
        .read_to_end(&mut contents)
        .map_err(|_| invalid_source())?;
    if contents.len() as u64 > MAX_LOGIN_FILE_BYTES {
        return Err(invalid_size());
    }
    match kind {
        LoginFile::Cookies
            if !contents.starts_with(b"# Netscape HTTP Cookie File")
                && !contents.starts_with(b"# HTTP Cookie File") =>
        {
            return Err("请选用以 # Netscape HTTP Cookie File 开头的 Cookies 文本".into());
        }
        LoginFile::Netrc if contents.contains(&0) || std::str::from_utf8(&contents).is_err() => {
            return Err("无法解析账号文件（.netrc），请选择 UTF-8 文本文件".into());
        }
        _ => {}
    }

    let temp_error = || format!("无法在本机创建 {label} 临时副本");
    let mut builder = tempfile::Builder::new();
    builder.prefix(match kind {
        LoginFile::Cookies => "quickdownload-cookies-",
        LoginFile::Netrc => "quickdownload-netrc-",
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let directory = builder.tempdir().map_err(|_| temp_error())?;
    let copy = LoginFileCopy { directory, kind };
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(copy.path())
            .and_then(|mut output| output.write_all(&contents))
            .map_err(|_| temp_error())?;
    }
    #[cfg(not(unix))]
    fs::write(copy.path(), contents).map_err(|_| temp_error())?;
    Ok(copy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn custom_referer_and_user_agent_are_site_scoped_and_validated() {
        let mut connection = Connection::default();
        connection.site_request_headers.insert(
            DOUYIN_SITE.into(),
            SiteRequestHeaders {
                referer: Some(" https://www.douyin.com/jingxuan?modal_id=12345#start ".into()),
                user_agent: Some(" QuickDownload test agent/1.0 ".into()),
            },
        );
        let prepared = connection.prepare(Some(DOUYIN_SITE)).unwrap();
        assert!(prepared.args().iter().any(
            |arg| arg == "--add-headers=Referer:https://www.douyin.com/jingxuan?modal_id=12345"
        ));
        assert!(prepared
            .args()
            .iter()
            .any(|arg| arg == "--add-headers=User-Agent:QuickDownload test agent/1.0"));
        assert!(!connection.allows_douyin_guest());
        for site in [None, Some("youtube.com"), Some("douyin.com.example.test")] {
            let prepared = connection.prepare(site).unwrap();
            assert!(prepared
                .args()
                .iter()
                .all(|arg| !arg.to_string_lossy().starts_with("--add-headers")));
        }
        let encoded = serde_json::to_value(&connection).unwrap();
        let decoded: Connection = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, connection);
        assert!(!format!("{connection:?}").contains("QuickDownload test agent"));
        for referer in [
            "file:///tmp/site",
            "https://user:password@example.com/",
            "https://example.com/\r\nX-Test: y",
        ] {
            let value = SiteRequestHeaders {
                referer: Some(referer.into()),
                ..Default::default()
            };
            assert!(value.values().is_err());
        }
        for user_agent in ["", "hello\nCookie: secret", "agent\ttext", "自定义"] {
            let value = SiteRequestHeaders {
                user_agent: Some(user_agent.into()),
                ..Default::default()
            };
            assert!(value.values().is_err());
        }
        assert!(
            serde_json::from_str::<SiteRequestHeaders>(r#"{"authorization":"secret"}"#).is_err()
        );
    }

    #[test]
    fn site_arguments_follow_source_aliases_and_redact_sensitive_values() {
        let mut connection = Connection {
            youtube_metadata_language: Some(YoutubeMetadataLanguage::SimplifiedChinese),
            site_extractor_arguments: BTreeMap::from([
                (
                    YOUTUBE_SITE.into(),
                    "youtube:po-token=web.gvs+example-private-value;skip=dash".into(),
                ),
                ("bilibili.com".into(), "bilibili:example_flag".into()),
            ]),
            ..Default::default()
        };
        let args = |prepared: &PreparedConnection| {
            prepared
                .args()
                .windows(2)
                .filter(|pair| pair[0] == "--extractor-args")
                .map(|pair| pair[1].to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        let youtube = connection
            .prepare(site_for_url("https://youtu.be/fixture").as_deref())
            .unwrap();
        assert_eq!(
            args(&youtube),
            ["youtube:lang=zh-CN;po_token=web.gvs+example-private-value;skip=dash"]
        );
        assert_eq!(
            youtube.redact("ERROR: example-private-value or web.gvs+example-private-value"),
            "ERROR: [解析凭据] or [解析凭据]"
        );
        assert!(!format!("{connection:?}").contains("example-private-value"));
        let bilibili = connection.prepare(Some("space.bilibili.com")).unwrap();
        assert_eq!(args(&bilibili), ["bilibili:example_flag"]);
        assert!(args(&connection.prepare(Some("example.test")).unwrap()).is_empty());
        assert!(args(&connection.prepare(None).unwrap()).is_empty());

        assert!(connection.allows_douyin_guest());
        connection
            .site_extractor_arguments
            .insert(DOUYIN_SITE.into(), "douyin:fixture=1".into());
        assert!(!connection.allows_douyin_guest());
        assert_eq!(
            args(&connection.prepare(Some(DOUYIN_SITE)).unwrap()),
            ["douyin:fixture=1"]
        );
    }

    #[test]
    fn login_settings_match_the_initial_site_and_fall_back_to_legacy_settings() {
        let root = tempfile::tempdir().unwrap();
        let cookie_path = root.path().join("site-cookies.txt");
        let cookies = b"# Netscape HTTP Cookie File\n";
        fs::write(&cookie_path, cookies).unwrap();
        let mut connection: Connection =
            serde_json::from_str(r#"{"cookieBrowser":"chrome"}"#).unwrap();
        connection.site_logins.extend([
            (
                "youtube.com".into(),
                SiteLogin::Browser {
                    browser: CookieBrowser::Firefox,
                    profile: Some("Profile 1".into()),
                },
            ),
            (
                "douyin.com".into(),
                SiteLogin::File {
                    path: cookie_path.to_string_lossy().into_owned(),
                },
            ),
            ("bilibili.com".into(), SiteLogin::Anonymous),
        ]);
        let saved = serde_json::to_string(&connection).unwrap();
        let connection: Connection = serde_json::from_str(&saved).unwrap();
        for (address, expected) in [
            ("youtu.be/fixture", Some("firefox:Profile 1")),
            (
                "https://music.youtube.com/watch?v=fixture",
                Some("firefox:Profile 1"),
            ),
            (
                "https://www.youtube.com.example.org/watch?v=fixture",
                Some("chrome"),
            ),
            ("www.bilibili.com/video/fixture", None),
        ] {
            let site = login_site(address).unwrap();
            let prepared = connection.prepare(Some(&site)).unwrap();
            let browser = prepared
                .args()
                .windows(2)
                .find(|args| args[0] == "--cookies-from-browser")
                .and_then(|args| args[1].to_str());
            assert_eq!(browser, expected, "{address}");
            assert!(!prepared.args().iter().any(|arg| arg == "--cookies"));
        }
        let douyin =
            login_site("https://www.douyin.com/jingxuan?modal_id=7687104957715156287").unwrap();
        let prepared = connection.prepare(Some(&douyin)).unwrap();
        assert!(!prepared
            .args()
            .iter()
            .any(|arg| arg == "--cookies-from-browser"));
        let copy = prepared
            .args()
            .windows(2)
            .find(|args| args[0] == "--cookies")
            .unwrap();
        assert_eq!(fs::read(&copy[1]).unwrap(), cookies);
        fs::remove_file(cookie_path).unwrap();
        assert!(connection.prepare(Some(&douyin)).is_err());
        assert!(connection.prepare(Some("youtube.com")).is_ok());
        for invalid in [
            "",
            ".",
            "/video",
            "file:///tmp/cookies",
            "https://user@example.com",
        ] {
            assert!(login_site(invalid).is_none(), "{invalid}");
        }
        assert_eq!(
            login_site("http://[::1]:6543/path").as_deref(),
            Some("[::1]:6543")
        );
    }

    #[test]
    fn bilibili_space_inherits_site_login_and_preserves_explicit_space_settings() {
        let mut connection = Connection {
            cookie_browser: Some(CookieBrowser::Chrome),
            site_logins: BTreeMap::from([("bilibili.com".into(), SiteLogin::Anonymous)]),
            ..Default::default()
        };
        let browser = |site| {
            let prepared = connection.prepare(Some(site)).unwrap();
            prepared.args().windows(2).find_map(|args| {
                (args[0] == "--cookies-from-browser").then(|| args[1].to_string_lossy().into_owned())
            })
        };
        assert_eq!(browser("space.bilibili.com"), None);
        assert_eq!(browser("space.bilibili.com:8443"), Some("chrome".into()));
        assert_eq!(browser("media.example.test"), Some("chrome".into()));
        connection.site_logins.insert(
            "space.bilibili.com".into(),
            SiteLogin::Browser {
                browser: CookieBrowser::Firefox,
                profile: None,
            },
        );
        let prepared = connection.prepare(Some("space.bilibili.com")).unwrap();
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| pair == ["--cookies-from-browser", "firefox"]));
    }

    #[test]
    fn website_network_overrides_follow_canonical_sites_and_keep_login_selection() {
        let mut connection: Connection = serde_json::from_str(
            r#"{
            "proxy":"http://127.0.0.1:7860", "cookieBrowser":"chrome",
            "siteNetworks":{
                "youtube.com":{"mode":"proxy","url":"socks5h://127.0.0.1:9000"},
                "douyin.com":{"mode":"direct"},
                "bilibili.com":{"mode":"system"}
            },
            "siteLogins":{"douyin.com":{"mode":"anonymous"}}
        }"#,
        )
        .unwrap();
        for (url, expected) in [
            ("https://youtu.be/test", Some("socks5h://127.0.0.1:9000")),
            (
                "https://music.youtube.com/test",
                Some("socks5h://127.0.0.1:9000"),
            ),
            ("https://v.douyin.com/test", Some("")),
            ("https://b23.tv/test", None),
            (
                "https://youtube.com.example.org/test",
                Some("http://127.0.0.1:7860"),
            ),
        ] {
            let site = login_site(url).unwrap();
            let prepared = connection.prepare(Some(&site)).unwrap();
            let proxy = prepared.args().windows(2).find(|args| args[0] == "--proxy");
            assert_eq!(proxy.and_then(|args| args[1].to_str()), expected, "{url}");
            assert_eq!(
                prepared
                    .args()
                    .iter()
                    .any(|arg| arg == "--cookies-from-browser"),
                site != DOUYIN_SITE
            );
        }
        assert!(connection.allows_douyin_guest());
        assert!(connection.network_for(Some(DOUYIN_SITE)).0);
        connection.site_networks.insert(
            DOUYIN_SITE.into(),
            SiteNetwork::Proxy {
                url: "http://127.0.0.1:7860".into(),
            },
        );
        assert!(!connection.allows_douyin_guest());
        connection.site_networks.insert(
            "another.example".into(),
            SiteNetwork::Proxy {
                url: "http://user:secret@127.0.0.1:7860".into(),
            },
        );
        let error = connection.validate().unwrap_err();
        assert!(error.contains("another.example") && !error.contains("secret"));
        assert!(!format!("{connection:?}").contains("secret"));
        connection.site_networks.remove("another.example");
        connection
            .site_networks
            .insert("www.youtube.com".into(), SiteNetwork::Direct);
        assert!(connection.validate().is_err());
    }

    #[test]
    fn netrc_is_scoped_to_the_selected_website_and_kept_out_of_the_command_line() {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("my accounts.txt");
        let contents = "machine vimeo login fixture-account password fixture-password\n";
        fs::write(&source, contents).unwrap();
        let mut connection = Connection {
            cookie_browser: Some(CookieBrowser::Chrome),
            site_logins: BTreeMap::from([(
                "vimeo.com".into(),
                SiteLogin::Netrc {
                    path: source.to_string_lossy().into_owned(),
                },
            )]),
            ..Default::default()
        };
        let saved = serde_json::to_string(&connection).unwrap();
        assert!(!saved.contains("fixture-password"));
        connection = serde_json::from_str(&saved).unwrap();
        let prepared = connection.prepare(Some("vimeo.com")).unwrap();
        let args = prepared.args();
        assert!(args.iter().any(|arg| arg == "--netrc"));
        assert!(!args
            .iter()
            .any(|arg| arg == "--cookies" || arg == "--cookies-from-browser"));
        let copy = PathBuf::from(
            &args
                .windows(2)
                .find(|pair| pair[0] == "--netrc-location")
                .unwrap()[1],
        );
        assert_ne!(copy, source);
        assert_eq!(fs::read_to_string(&copy).unwrap(), contents);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(!format!("{args:?}").contains("fixture-password"));
        assert_eq!(
            prepared.redact("Failed to parse .netrc: bad follower token 'fixture-password'"),
            NETRC_PARSE_HINT
        );
        assert_eq!(
            prepared.redact(&copy.to_string_lossy()),
            "账号文件（.netrc）"
        );
        drop(prepared);
        assert!(!copy.exists());
        assert_eq!(fs::read_to_string(&source).unwrap(), contents);
        let unrelated = connection.prepare(Some("example.net")).unwrap();
        assert!(unrelated
            .args()
            .iter()
            .any(|arg| arg == "--cookies-from-browser"));
        assert!(!unrelated.args().iter().any(|arg| arg == "--netrc"));
        fs::remove_file(&source).unwrap();
        assert!(connection
            .prepare(Some("vimeo.com"))
            .err()
            .unwrap()
            .contains("账号文件"));
        assert!(connection.prepare(Some("example.net")).is_ok());
    }

    #[test]
    fn defaults_are_private_and_compatible_with_older_settings() {
        let connection: Connection = serde_json::from_str("{}").unwrap();
        assert_eq!(connection, Connection::default());
        let prepared = connection.prepare(None).unwrap();
        assert!(prepared
            .args()
            .iter()
            .all(|arg| !arg.to_string_lossy().contains("cookies")));
        assert!(!prepared.args().contains(&OsString::from("--proxy")));
    }

    #[test]
    fn local_address_settings_are_neutral_for_old_snapshots_and_use_one_flag() {
        let legacy: Connection = serde_json::from_str(r#"{"direct":true,"retries":4}"#).unwrap();
        let json = serde_json::to_value(&legacy).unwrap();
        assert!(!json.as_object().unwrap().contains_key("ipFamily"));
        assert!(!json.as_object().unwrap().contains_key("sourceAddress"));
        let network_flags = ["--force-ipv4", "--force-ipv6", "--source-address"];
        let neutral = legacy.prepare(None).unwrap();
        assert!(network_flags
            .iter()
            .all(|flag| !neutral.args().contains(&OsString::from(flag))));

        for (ip_family, expected) in [
            (IpFamily::Ipv4, "--force-ipv4"),
            (IpFamily::Ipv6, "--force-ipv6"),
        ] {
            let connection = Connection {
                ip_family,
                ..legacy.clone()
            };
            let prepared = connection.prepare(None).unwrap();
            let applied: Vec<_> = prepared
                .args()
                .iter()
                .filter_map(|arg| arg.to_str())
                .filter(|arg| network_flags.contains(arg))
                .collect();
            assert_eq!(applied, [expected]);
        }

        let bound: Connection = serde_json::from_str(
            r#"{"ipFamily":"ipv6","sourceAddress":" 0:0:0:0:0:0:0:1 ","direct":true}"#,
        )
        .unwrap();
        let transfer = DownloadTransfer {
            retries: Some(0),
            ..Default::default()
        };
        let prepared = bound.prepare_for_download(&transfer, None).unwrap();
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| pair == ["--source-address", "::1"]));
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| pair == ["--retries", "0"]));
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| pair == ["--proxy", ""]));
        assert!(!prepared.args().contains(&OsString::from("--force-ipv6")));
        assert_eq!(serde_json::to_value(&bound).unwrap()["ipFamily"], "ipv6");
    }

    #[test]
    fn local_address_requires_a_literal_and_the_selected_family() {
        for source in [
            "localhost",
            "127.0.0.1:8080",
            "127.0.0.1/8",
            "127.000.0.1",
            "[::1]",
            "fe80::1%en0",
            "127.0.0.1 --force-ipv6",
        ] {
            let connection = Connection {
                source_address: Some(source.into()),
                ..Default::default()
            };
            assert!(
                connection.validate().unwrap_err().contains("IPv4 或 IPv6"),
                "{source}"
            );
        }
        for (ip_family, source) in [(IpFamily::Ipv4, "::1"), (IpFamily::Ipv6, "127.0.0.1")] {
            let connection = Connection {
                ip_family,
                source_address: Some(source.into()),
                ..Default::default()
            };
            assert!(connection.validate().unwrap_err().contains("版本不一致"));
        }
        let connection = Connection {
            source_address: Some("127.0.0.1".into()),
            ..Default::default()
        };
        assert!(connection
            .prepare(None)
            .unwrap()
            .args()
            .windows(2)
            .any(|pair| pair == ["--source-address", "127.0.0.1"]));
    }

    #[test]
    fn network_and_browser_arguments_keep_values_separate() {
        let connection = Connection {
            direct: true,
            cookie_browser: Some(CookieBrowser::Chrome),
            cookie_profile: Some("Profile 1".into()),
            fragment_concurrency: 4,
            speed_limit_kib: Some(512),
            ..Connection::default()
        };
        let prepared = connection.prepare(None).unwrap();
        let args = prepared.args();
        assert!(args
            .windows(2)
            .any(|pair| pair == [OsStr::new("--proxy"), OsStr::new("")]));
        assert!(args.windows(2).any(|pair| pair
            == [
                OsStr::new("--cookies-from-browser"),
                OsStr::new("chrome:Profile 1")
            ]));
        assert!(args
            .windows(2)
            .any(|pair| pair == [OsStr::new("--limit-rate"), OsStr::new("512K")]));
        assert!(args
            .windows(2)
            .any(|pair| pair == [OsStr::new("--concurrent-fragments"), OsStr::new("4")]));
    }

    #[test]
    fn task_transfer_overrides_keep_auth_and_proxy() {
        let connection = Connection {
            proxy: Some("http://127.0.0.1:8888".into()),
            cookie_browser: Some(CookieBrowser::Chrome),
            retries: 2,
            fragment_concurrency: 4,
            speed_limit_kib: Some(512),
            ..Connection::default()
        };
        let global = connection.prepare(None).unwrap();
        assert_eq!(
            global.args(),
            connection
                .prepare_for_download(&DownloadTransfer::default(), None)
                .unwrap()
                .args()
        );
        let transfer: DownloadTransfer = serde_json::from_str(
            r#"{"speedLimit":"unlimited","retries":0,"fragmentRetries":5,"fragmentConcurrency":8}"#,
        )
        .unwrap();
        let overridden = connection.prepare_for_download(&transfer, None).unwrap();
        for (flag, value) in [
            ("--retries", "0"),
            ("--fragment-retries", "5"),
            ("--concurrent-fragments", "8"),
            ("--proxy", "http://127.0.0.1:8888"),
            ("--cookies-from-browser", "chrome"),
        ] {
            assert!(overridden
                .args()
                .windows(2)
                .any(|pair| pair == [OsStr::new(flag), OsStr::new(value)]));
        }
        assert!(!overridden.args().iter().any(|arg| arg == "--limit-rate"));

        let capped = connection
            .prepare_for_download(
                &DownloadTransfer {
                    speed_limit: Some(SpeedLimit::KibPerSecond(128)),
                    ..DownloadTransfer::default()
                },
                None,
            )
            .unwrap();
        assert!(capped
            .args()
            .windows(2)
            .any(|pair| pair == [OsStr::new("--limit-rate"), OsStr::new("128K")]));
        assert!(capped
            .args()
            .windows(2)
            .any(|pair| pair == [OsStr::new("--fragment-retries"), OsStr::new("2")]));
    }

    #[test]
    fn task_transfer_round_trips_and_checks_bounds() {
        let transfer: DownloadTransfer =
            serde_json::from_str(r#"{"speedLimit":{"kibPerSecond":256},"fragmentRetries":0}"#)
                .unwrap();
        assert!(transfer.validate().is_ok());
        assert_eq!(
            serde_json::to_value(&transfer).unwrap(),
            serde_json::json!({"speedLimit": {"kibPerSecond": 256}, "fragmentRetries": 0})
        );
        let legacy =
            serde_json::to_value(crate::smoke::options(crate::model::Mode::Video)).unwrap();
        assert!(legacy.get("transfer").is_none());
        let options: crate::model::DownloadOptions = serde_json::from_value(legacy).unwrap();
        assert!(options.transfer.is_empty());
        for invalid in [
            r#"{"retries":21}"#,
            r#"{"fragmentRetries":21}"#,
            r#"{"fragmentConcurrency":0}"#,
            r#"{"fragmentConcurrency":17}"#,
            r#"{"speedLimit":{"kibPerSecond":0}}"#,
            r#"{"speedLimit":{"kibPerSecond":1048577}}"#,
        ] {
            let transfer: DownloadTransfer = serde_json::from_str(invalid).unwrap();
            assert!(transfer.validate().is_err(), "{invalid}");
        }
    }

    #[test]
    fn extractor_retry_is_resolved_by_task_then_site_then_global() {
        let legacy = Connection::default().prepare(None).unwrap();
        assert!(legacy
            .args()
            .windows(2)
            .any(|pair| pair == ["--extractor-retries", "1"]));
        assert!(!legacy.args().iter().any(|option| option == "--retry-sleep"));
        let connection: Connection = serde_json::from_value(serde_json::json!({
            "extractorRetry": { "count": 2, "delay": { "mode": "fixed", "seconds": 3 } },
            "siteExtractorRetries": {
                "youtube.com": { "count": 4, "delay": { "mode": "linear", "initialSeconds": 0, "stepSeconds": 2, "maxSeconds": 15 } }
            }
        })).unwrap();
        let checks = |prepared: &PreparedConnection, count: &str, expected_delay: Option<&str>| {
            assert!(prepared
                .args()
                .windows(2)
                .any(|pair| pair == ["--extractor-retries", count]));
            let delay = prepared.args().windows(2).find_map(|pair| {
                (pair[0] == "--retry-sleep")
                    .then(|| pair[1].to_str())
                    .flatten()
                    .filter(|scope| scope.starts_with("extractor:"))
            });
            assert_eq!(delay, expected_delay);
        };
        checks(
            &connection.prepare(Some("www.example.net")).unwrap(),
            "2",
            Some("extractor:3"),
        );
        checks(
            &connection.prepare(Some("youtube.com")).unwrap(),
            "4",
            Some("extractor:linear=0:15:2"),
        );
        let task: DownloadTransfer = serde_json::from_value(serde_json::json!({
            "extractorRetry": { "count": 0, "delay": { "mode": "fixed", "seconds": 1 } },
            "httpRetryDelay": { "mode": "linear", "initialSeconds": 2, "stepSeconds": 3, "maxSeconds": 12 }
        })).unwrap();
        let prepared = connection
            .prepare_for_download(&task, Some("youtube.com"))
            .unwrap();
        checks(&prepared, "0", None);
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| pair == ["--retry-sleep", "http:linear=2:12:3"]));
        let mut invalid = connection;
        invalid
            .site_extractor_retries
            .insert("www.youtube.com".into(), task.extractor_retry.unwrap());
        assert!(invalid.validate().is_err());
        for invalid in [
            r#"{"count":21}"#,
            r#"{"count":2,"delay":{"mode":"linear","initialSeconds":3,"stepSeconds":0,"maxSeconds":15}}"#,
            r#"{"count":2,"delay":{"mode":"linear","initialSeconds":20,"stepSeconds":1,"maxSeconds":15}}"#,
        ] {
            let setting: ExtractorRetry = serde_json::from_str(invalid).unwrap();
            assert!(setting.validate().is_err(), "{invalid}");
        }
    }

    #[test]
    fn transfer_resilience_has_scoped_args_and_unchanged_defaults() {
        let default = Connection::default().prepare(None).unwrap();
        assert!(default
            .args()
            .windows(2)
            .any(|pair| pair == [OsStr::new("--socket-timeout"), OsStr::new("15")]));
        assert!(!default.args().iter().any(|flag| flag == "--retry-sleep"
            || flag == "--downloader"
            || flag == "--file-access-retries"
            || flag == "--http-chunk-size"
            || flag == "--abort-on-unavailable-fragments"
            || flag == "--skip-unavailable-fragments"));

        let value = serde_json::json!({
            "socketTimeoutSeconds": 60,
            "httpRetryDelay": {"mode": "exponential", "initialSeconds": 2, "maxSeconds": 10},
            "fragmentRetryDelay": {"mode": "fixed", "seconds": 3},
            "fileAccessRetries": 4,
            "fileAccessRetryDelay": {"mode": "fixed", "seconds": 2},
            "httpChunkSizeKib": 4096,
            "fragmentPolicy": "abort",
            "hlsDownloader": "native",
        });
        let transfer: DownloadTransfer = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&transfer).unwrap(), value);
        let prepared = Connection::default()
            .prepare_for_download(&transfer, None)
            .unwrap();
        for (flag, value) in [
            ("--socket-timeout", "60"),
            ("--retry-sleep", "http:exp=2:10:2"),
            ("--retry-sleep", "fragment:3"),
            ("--retry-sleep", "file_access:2"),
            ("--file-access-retries", "4"),
            ("--http-chunk-size", "4096K"),
            ("--downloader", "m3u8:native"),
        ] {
            assert!(prepared
                .args()
                .windows(2)
                .any(|pair| pair == [OsStr::new(flag), OsStr::new(value)]));
        }
        assert!(prepared
            .args()
            .iter()
            .any(|flag| flag == "--abort-on-unavailable-fragments"));
        for invalid in [
            r#"{"socketTimeoutSeconds":0}"#,
            r#"{"socketTimeoutSeconds":301}"#,
            r#"{"httpRetryDelay":{"mode":"fixed","seconds":121}}"#,
            r#"{"fragmentRetryDelay":{"mode":"exponential","initialSeconds":0,"maxSeconds":10}}"#,
            r#"{"httpRetryDelay":{"mode":"exponential","initialSeconds":5,"maxSeconds":4}}"#,
            r#"{"fileAccessRetries":21}"#,
            r#"{"fileAccessRetryDelay":{"mode":"fixed","seconds":121}}"#,
            r#"{"httpChunkSizeKib":0}"#,
            r#"{"httpChunkSizeKib":1048577}"#,
        ] {
            let transfer: DownloadTransfer = serde_json::from_str(invalid).unwrap();
            assert!(transfer.validate().is_err(), "{invalid}");
        }
    }

    #[test]
    fn ffmpeg_downloader_is_scoped_to_hls_and_invalid_names_are_rejected() {
        let value = serde_json::json!({ "hlsDownloader": "ffmpeg" });
        let transfer: DownloadTransfer = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&transfer).unwrap(), value);
        let prepared = Connection::default()
            .prepare_for_download(&transfer, None)
            .unwrap();
        assert!(prepared
            .args()
            .windows(2)
            .any(|pair| { pair == [OsStr::new("--downloader"), OsStr::new("m3u8:ffmpeg")] }));
        assert!(serde_json::from_str::<DownloadTransfer>(r#"{"hlsDownloader":"aria2c"}"#).is_err());
    }

    #[test]
    fn transfer_pacing_checks_ranges_and_uses_native_flags() {
        let value = serde_json::json!({
            "extractorRequestDelaySeconds": 2,
            "subtitleDelaySeconds": 3,
            "downloadDelay": {"minSeconds": 4, "maxSeconds": 6},
            "throttledRateKib": 64,
        });
        let transfer: DownloadTransfer = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&transfer).unwrap(), value);
        let limited = Connection {
            speed_limit_kib: Some(64),
            ..Connection::default()
        };
        assert_eq!(
            limited.validate_download_speed(&transfer),
            Err(THROTTLED_RATE_CONFLICT.into())
        );
        let overridden = DownloadTransfer {
            speed_limit: Some(SpeedLimit::Unlimited),
            ..transfer
        };
        let prepared = limited.prepare_for_download(&overridden, None).unwrap();
        for (flag, value) in [
            ("--sleep-requests", "2"),
            ("--sleep-subtitles", "3"),
            ("--sleep-interval", "4"),
            ("--max-sleep-interval", "6"),
            ("--throttled-rate", "64K"),
        ] {
            assert!(prepared
                .args()
                .windows(2)
                .any(|pair| pair == [OsStr::new(flag), OsStr::new(value)]));
            assert!(!limited
                .prepare(None)
                .unwrap()
                .args()
                .iter()
                .any(|arg| arg == flag));
        }
        for invalid in [
            r#"{"extractorRequestDelaySeconds":121}"#,
            r#"{"subtitleDelaySeconds":121}"#,
            r#"{"downloadDelay":{"minSeconds":121}}"#,
            r#"{"downloadDelay":{"minSeconds":2,"maxSeconds":1}}"#,
            r#"{"downloadDelay":{"minSeconds":1,"maxSeconds":121}}"#,
            r#"{"throttledRateKib":0}"#,
            r#"{"throttledRateKib":1048577}"#,
            r#"{"speedLimit":{"kibPerSecond":64},"throttledRateKib":64}"#,
        ] {
            let transfer: DownloadTransfer = serde_json::from_str(invalid).unwrap();
            assert!(transfer.validate().is_err(), "{invalid}");
        }
    }

    #[test]
    fn rejects_proxy_credentials_and_browser_profile_paths() {
        for proxy in [
            "http://user:pass@example.com:8888",
            "https://user@example.com",
            "http://example.com/path",
            "file:///tmp/proxy",
            "http://127.0.0.1/#fragment",
        ] {
            assert!(validate_proxy(proxy).is_err(), "should reject {proxy}");
        }
        for proxy in [
            "https://proxy.example.com:443",
            "socks5h://[::1]:9090",
            "http://127.0.0.1:8888",
        ] {
            assert!(validate_proxy(proxy).is_ok(), "should accept {proxy}");
        }
        let connection = Connection {
            cookie_browser: Some(CookieBrowser::Firefox),
            cookie_profile: Some("../other-profile".into()),
            ..Connection::default()
        };
        assert!(connection.validate().is_err());
    }

    #[test]
    fn cookies_are_temporary_and_the_source_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("cookies.txt");
        let contents =
            b"# Netscape HTTP Cookie File\n.example.test\tTRUE\t/\tFALSE\t0\tdemo\tfake\n";
        fs::write(&source, contents).unwrap();
        let connection = Connection {
            cookie_file: Some(source.to_string_lossy().into_owned()),
            ..Connection::default()
        };
        let work = connection.prepare(None).unwrap();
        let temp_path = Path::new(work.args().last().unwrap()).to_owned();
        assert_ne!(source, temp_path);
        assert_eq!(fs::read(&temp_path).unwrap(), contents);
        assert_eq!(
            work.redact(&format!("Error at {}", temp_path.display())),
            "Error at Cookies 文件"
        );
        fs::write(&temp_path, b"changes from yt-dlp").unwrap();
        drop(work);
        assert!(!temp_path.exists());
        assert_eq!(fs::read(&source).unwrap(), contents);
        let with_browser = Connection {
            cookie_browser: Some(CookieBrowser::Chrome),
            ..connection
        };
        assert!(with_browser.validate().is_err());
    }
}
