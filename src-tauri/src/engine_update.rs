use crate::{connection::Connection, queue::Queue, subscriptions::now_seconds};
use reqwest::{header::HeaderMap, redirect, Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    future::Future,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tauri::{ipc::Channel, State};
use tokio::{io::AsyncWriteExt, process::Command, sync::Mutex};

const UPDATE_DIR: &str = "yt-dlp-updates";
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;
const MAX_EXPANDED: u64 = 512 * 1024 * 1024;
const METADATA_LIFETIME: Duration = Duration::from_secs(300);
const RETRY_FILE: &str = "github-retry-at";
const MAX_RETRY_TIMESTAMP: u64 = 253_402_300_799;

pub struct EngineUpdater {
    directory: PathBuf,
    installing: Mutex<()>,
    releases: Mutex<Vec<CachedRelease>>,
    retry_at: AtomicU64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    Stable,
    Nightly,
}

impl ReleaseChannel {
    fn repository(self) -> &'static str {
        match self {
            Self::Stable => "yt-dlp/yt-dlp",
            Self::Nightly => "yt-dlp/yt-dlp-nightly-builds",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Selection {
    channel: ReleaseChannel,
    version: String,
    sha256: String,
    #[serde(default)]
    instance: Option<uuid::Uuid>,
}

impl Selection {
    fn valid(&self) -> bool {
        version_parts(&self.version).is_some() && valid_digest(&self.sha256)
    }

    fn directory_name(&self) -> String {
        let base = format!(
            "{}-{}-{}",
            self.channel.name(),
            self.version,
            &self.sha256[..16]
        );
        match self.instance {
            Some(id) => format!("{base}-{id}"),
            None => base,
        }
    }
}

#[derive(Clone, Copy)]
struct Platform {
    archive: &'static str,
    source_executable: &'static str,
    executable: &'static str,
}

fn platform() -> Option<Platform> {
    if cfg!(all(
        target_os = "macos",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )) {
        Some(Platform {
            archive: "yt-dlp_macos.zip",
            source_executable: "yt-dlp_macos",
            executable: "yt-dlp",
        })
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some(Platform {
            archive: "yt-dlp_win.zip",
            source_executable: "yt-dlp.exe",
            executable: "yt-dlp.exe",
        })
    } else {
        None
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineInfo {
    version: Option<String>,
    channel: Option<ReleaseChannel>,
    supported: bool,
    retry_at: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableRelease {
    version: String,
    channel: ReleaseChannel,
    bytes: u64,
    can_install: bool,
    checked_at: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateError {
    message: String,
    retry_at: Option<u64>,
}

impl UpdateError {
    fn rate_limit(retry_at: u64) -> Self {
        Self {
            message: "GitHub 暂时限制引擎更新请求，当前引擎仍可使用。".into(),
            retry_at: Some(retry_at),
        }
    }
}

impl From<String> for UpdateError {
    fn from(message: String) -> Self {
        Self {
            message,
            retry_at: None,
        }
    }
}

impl From<&str> for UpdateError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    phase: &'static str,
    downloaded: u64,
    total: u64,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    immutable: bool,
    assets: Vec<GithubAsset>,
}

#[derive(Clone, Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
    browser_download_url: String,
}

#[derive(Clone)]
struct Release {
    selection: Selection,
    asset: GithubAsset,
}

#[derive(Clone)]
struct CachedRelease {
    release: Release,
    fetched: Instant,
    checked_at: u64,
}

impl EngineUpdater {
    pub fn new(data_directory: &Path) -> Self {
        let directory = data_directory.join(UPDATE_DIR);
        let mut contents = String::new();
        let retry_at = File::open(directory.join(RETRY_FILE))
            .and_then(|file| file.take(64).read_to_string(&mut contents))
            .ok()
            .and_then(|_| {
                contents
                    .parse()
                    .ok()
                    .filter(|timestamp| *timestamp <= MAX_RETRY_TIMESTAMP)
            })
            .unwrap_or(0);
        Self {
            directory,
            installing: Mutex::new(()),
            releases: Mutex::new(Vec::new()),
            retry_at: AtomicU64::new(retry_at),
        }
    }

    async fn info(&self, queue: &Queue) -> EngineInfo {
        let tool = queue.tools.refreshed();
        let version = match tool.yt_dlp_path() {
            Some(path) => executable_version(path).await.ok(),
            None => None,
        };
        let channel = read_selection(&self.directory)
            .filter(|selection| {
                platform().is_some_and(|target| {
                    installed_runtime(&self.directory, selection, target).is_some()
                })
            })
            .map(|selection| selection.channel);
        EngineInfo {
            version,
            channel,
            supported: platform().is_some(),
            retry_at: self.retry_at(),
        }
    }

    fn retry_at(&self) -> Option<u64> {
        let timestamp = self.retry_at.load(Ordering::Relaxed);
        (timestamp > now_seconds()).then_some(timestamp)
    }

    fn remember_retry(&self, timestamp: u64) {
        self.retry_at.store(timestamp, Ordering::Relaxed);
        // An unavailable update directory should not prevent enforcing the wait in memory.
        let _ = (|| -> io::Result<()> {
            fs::create_dir_all(&self.directory)?;
            let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
            write!(file, "{timestamp}")?;
            file.persist(self.directory.join(RETRY_FILE))?;
            Ok(())
        })();
    }

    async fn checked_release(
        &self,
        channel: ReleaseChannel,
        fetch: impl Future<Output = Result<Release, UpdateError>>,
    ) -> Result<CachedRelease, UpdateError> {
        let mut releases = self.releases.lock().await;
        releases.retain(|entry| entry.fetched.elapsed() < METADATA_LIFETIME);
        if let Some(entry) = releases
            .iter()
            .find(|entry| entry.release.selection.channel == channel)
        {
            return Ok(entry.clone());
        }
        if let Some(retry_at) = self.retry_at() {
            return Err(UpdateError::rate_limit(retry_at));
        }
        let release = fetch.await.inspect_err(|issue| {
            if let Some(timestamp) = issue.retry_at {
                self.remember_retry(timestamp);
            }
        })?;
        let entry = CachedRelease {
            release,
            fetched: Instant::now(),
            checked_at: now_seconds(),
        };
        releases.push(entry.clone());
        Ok(entry)
    }

    fn select(&self, selection: &Selection) -> Result<(), String> {
        let mut pointer = tempfile::NamedTempFile::new_in(&self.directory).map_err(file_error)?;
        serde_json::to_writer(pointer.as_file_mut(), selection)
            .map_err(|error| format!("无法保存引擎版本。{error}"))?;
        pointer.as_file().sync_all().map_err(file_error)?;
        pointer
            .persist(self.directory.join("active.json"))
            .map_err(|failure| file_error(failure.error))?;
        Ok(())
    }

    async fn install(
        &self,
        client: &Client,
        release: Release,
        target: Platform,
        progress: impl Fn(UpdateProgress),
    ) -> Result<(), String> {
        let total = release.asset.size;
        let report = |phase, downloaded| {
            progress(UpdateProgress {
                phase,
                downloaded,
                total,
            })
        };
        let mut selection = release.selection;
        fs::create_dir_all(&self.directory).map_err(file_error)?;
        if let Some(executable) = installed_runtime(&self.directory, &selection, target) {
            report("verifying", total);
            if verify_version(&executable, &selection.version)
                .await
                .is_ok()
            {
                return self.select(&selection);
            }
        }
        // Keep existing directories intact because a worker may still be using them.
        if self.directory.join(selection.directory_name()).exists() {
            selection.instance = Some(uuid::Uuid::new_v4());
        }
        let work = tempfile::Builder::new()
            .prefix(".incoming-")
            .tempdir_in(&self.directory)
            .map_err(file_error)?;
        let archive = work.path().join("engine.zip");
        let mut response =
            checked_response(client.get(release.asset.browser_download_url).send().await)?;
        let mut output = tokio::fs::File::create(&archive)
            .await
            .map_err(file_error)?;
        let mut received = 0;
        let mut last_report = 0;
        report("downloading", 0);
        while let Some(chunk) = response.chunk().await.map_err(network_error)? {
            received += chunk.len() as u64;
            if received > total {
                return Err("引擎下载大小与官方发布记录不符".into());
            }
            output.write_all(&chunk).await.map_err(file_error)?;
            if received - last_report >= 512 * 1024 {
                report("downloading", received);
                last_report = received;
            }
        }
        output.flush().await.map_err(file_error)?;
        drop(output);
        report("verifying", received);
        let runtime = work.path().join("runtime");
        let expected = selection.clone();
        let local_archive = archive.clone();
        let local_runtime = runtime.clone();
        tokio::task::spawn_blocking(move || {
            stage_runtime(&local_archive, &local_runtime, &expected, total, target)
        })
        .await
        .map_err(|error| format!("解包任务中断。{error}"))??;
        verify_version(&runtime.join(target.executable), &selection.version).await?;
        fs::rename(&runtime, self.directory.join(selection.directory_name()))
            .map_err(file_error)?;
        self.select(&selection)
    }
}

fn read_selection(directory: &Path) -> Option<Selection> {
    let contents = fs::read(directory.join("active.json")).ok()?;
    let selection: Selection = serde_json::from_slice(&contents).ok()?;
    selection.valid().then_some(selection)
}

fn installed_runtime(directory: &Path, selection: &Selection, target: Platform) -> Option<PathBuf> {
    let runtime = directory.join(selection.directory_name());
    let executable = runtime.join(target.executable);
    (executable.is_file()
        && runtime.join("_internal").is_dir()
        && fs::read_to_string(runtime.join(".archive-sha256"))
            .ok()?
            .trim()
            == selection.sha256)
        .then_some(executable)
}

pub fn active_runtime(data_directory: &Path) -> Option<PathBuf> {
    let directory = data_directory.join(UPDATE_DIR);
    let target = platform()?;
    let selection = read_selection(&directory)?;
    installed_runtime(&directory, &selection, target)
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn version_parts(version: &str) -> Option<Vec<u32>> {
    if version.len() > 25 {
        return None;
    }
    let parts = version
        .split('.')
        .map(|part| {
            (!part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect::<Option<Vec<u32>>>()?;
    (matches!(parts.len(), 3 | 4)
        && (2000..=9999).contains(&parts[0])
        && (1..=12).contains(&parts[1])
        && (1..=31).contains(&parts[2]))
    .then_some(parts)
}

async fn executable_version(path: &Path) -> Result<String, String> {
    let mut command = Command::new(path);
    command
        .args(["--ignore-config", "--no-plugin-dirs", "--version"])
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let output = tokio::time::timeout(Duration::from_secs(45), command.output())
        .await
        .map_err(|_| "无法在 45 秒内获得 yt-dlp 版本".to_owned())?
        .map_err(|error| format!("无法启动 yt-dlp。{error}"))?;
    let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() || version_parts(&version).is_none() {
        return Err("yt-dlp 未返回有效的版本号".into());
    }
    Ok(version)
}

async fn verify_version(path: &Path, expected: &str) -> Result<(), String> {
    if executable_version(path).await? != expected {
        return Err("解包后的引擎版本与官方发布记录不符".into());
    }
    Ok(())
}

pub(crate) fn client(connection: &Connection) -> Result<Client, String> {
    let mut builder = Client::builder()
        .user_agent(concat!("QuickDownload/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .timeout(Duration::from_secs(600))
        .redirect(redirect::Policy::custom(|attempt| {
            let host = attempt.url().host_str();
            if attempt.previous().len() >= 5
                || attempt.url().scheme() != "https"
                || !matches!(
                    host,
                    Some("github.com" | "release-assets.githubusercontent.com" | "api.github.com")
                )
            {
                attempt.error("unexpected GitHub release redirect")
            } else {
                attempt.follow()
            }
        }));
    if connection.direct {
        builder = builder.no_proxy();
    } else if let Some(proxy) = &connection.proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy.trim()).map_err(network_error)?);
    }
    builder.build().map_err(network_error)
}

pub(crate) fn checked_response(response: Result<Response, reqwest::Error>) -> Result<Response, String> {
    response
        .and_then(Response::error_for_status)
        .map_err(network_error)
}

fn network_error(error: reqwest::Error) -> String {
    if let Some(status) = error.status() {
        return format!("GitHub 返回 {status}。可稍后重试。");
    }
    format!("无法连接 GitHub 更新源。{}", error.without_url())
}

fn file_error(error: io::Error) -> String {
    format!("无法保存 yt-dlp 更新。{error}")
}

async fn latest(
    client: &Client,
    channel: ReleaseChannel,
    target: Platform,
) -> Result<Release, UpdateError> {
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        channel.repository()
    );
    let response = client
        .get(&url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(network_error)?;
    read_release(response, channel, target).await
}

fn rate_limit_deadline(status: StatusCode, headers: &HeaderMap, now: u64) -> Option<u64> {
    if !matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS
    ) {
        return None;
    }
    let number = |key| headers.get(key)?.to_str().ok()?.parse::<u64>().ok();
    let delay = number("retry-after")
        .and_then(|seconds| now.checked_add(seconds.max(1)))
        .filter(|value| *value <= MAX_RETRY_TIMESTAMP);
    let exhausted = number("x-ratelimit-remaining") == Some(0);
    let reset = exhausted
        .then(|| number("x-ratelimit-reset"))
        .flatten()
        .filter(|value| (now + 1..=MAX_RETRY_TIMESTAMP).contains(value));
    let limited = status == StatusCode::TOO_MANY_REQUESTS || exhausted || delay.is_some();
    limited.then(|| {
        delay
            .into_iter()
            .chain(reset)
            .max()
            .unwrap_or_else(|| now.saturating_add(60))
    })
}

async fn read_release(
    response: Response,
    channel: ReleaseChannel,
    target: Platform,
) -> Result<Release, UpdateError> {
    let status = response.status();
    if !status.is_success() {
        let now = now_seconds();
        if let Some(timestamp) = rate_limit_deadline(status, response.headers(), now) {
            return Err(UpdateError::rate_limit(timestamp));
        }
        if status == StatusCode::FORBIDDEN {
            // Secondary limits can be reported only in the GitHub JSON error message.
            if let Ok(body) = read_body(response, 32 * 1024).await {
                #[derive(Deserialize)]
                struct GithubError {
                    message: String,
                }
                if serde_json::from_slice::<GithubError>(&body)
                    .is_ok_and(|error| error.message.to_ascii_lowercase().contains("rate limit"))
                {
                    return Err(UpdateError::rate_limit(now.saturating_add(60)));
                }
            }
        }
        return Err(format!("GitHub 返回 {status}。可稍后重试。").into());
    }
    let contents = read_body(response, 2 * 1024 * 1024).await?;
    let release = serde_json::from_slice(&contents).map_err(|_| "无法读取 GitHub 发布记录")?;
    Ok(validate_release(release, channel, target)?)
}

pub(crate) async fn read_body(mut response: Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut contents = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if contents.len() + chunk.len() > max_bytes {
            return Err("GitHub 发布记录大小超出预期".into());
        }
        contents.extend_from_slice(&chunk);
    }
    Ok(contents)
}

fn validate_release(
    metadata: GithubRelease,
    channel: ReleaseChannel,
    target: Platform,
) -> Result<Release, String> {
    if metadata.draft || !metadata.immutable || version_parts(&metadata.tag_name).is_none() {
        return Err("无法确认官方发布版本的完整性".into());
    }
    let asset = metadata
        .assets
        .into_iter()
        .find(|asset| asset.name == target.archive)
        .ok_or("官方发布中没有适用于本机的目录包")?;
    let expected_url = format!(
        "https://github.com/{}/releases/download/{}/{}",
        channel.repository(),
        metadata.tag_name,
        target.archive
    );
    let digest = asset
        .digest
        .as_deref()
        .and_then(|value| value.strip_prefix("sha256:"))
        .filter(|value| valid_digest(value))
        .ok_or("官方发布缺少有效的 SHA-256 校验值")?;
    if asset.state != "uploaded"
        || !(1..=MAX_DOWNLOAD).contains(&asset.size)
        || asset.browser_download_url != expected_url
    {
        return Err("官方发布附件地址或大小异常".into());
    }
    let selection = Selection {
        channel,
        version: metadata.tag_name,
        sha256: digest.to_owned(),
        instance: None,
    };
    Ok(Release { selection, asset })
}

fn can_install(info: &EngineInfo, candidate: &Selection) -> bool {
    if info.version.as_deref() == Some(&candidate.version) {
        return false;
    }
    if info
        .channel
        .is_some_and(|channel| channel != candidate.channel)
    {
        return true;
    }
    match info.version.as_deref().and_then(version_parts) {
        Some(current) => version_parts(&candidate.version).is_some_and(|next| next > current),
        None => true,
    }
}

fn verify_archive(path: &Path, selection: &Selection, size: u64) -> Result<File, String> {
    let mut file = File::open(path).map_err(file_error)?;
    if file.metadata().map_err(file_error)?.len() != size {
        return Err("下载大小与官方发布记录不符".into());
    }
    let mut sha256 = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).map_err(file_error)?;
        if count == 0 {
            break;
        }
        sha256.update(&buffer[..count]);
    }
    if hex::encode(sha256.finalize()) != selection.sha256 {
        return Err("下载文件未通过 SHA-256 校验".into());
    }
    io::Seek::rewind(&mut file).map_err(file_error)?;
    Ok(file)
}

fn archive_path(name: &str, target: Platform) -> Result<PathBuf, String> {
    let name = name.trim_end_matches('/');
    let path = Path::new(name);
    if name.contains(['\\', ':', '\0', '<', '>', '|', '"', '?', '*'])
        || name
            .split('/')
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']) || windows_device_name(part))
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err("引擎目录包包含无效路径".into());
    }
    if name == target.source_executable {
        return Ok(PathBuf::from(target.executable));
    }
    if path.starts_with("_internal") {
        return Ok(path.to_path_buf());
    }
    Err("引擎目录包结构与官方目录格式不符".into())
}

fn windows_device_name(part: &str) -> bool {
    let basename = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end()
        .to_ascii_uppercase();
    matches!(basename.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || basename
            .strip_prefix("COM")
            .or_else(|| basename.strip_prefix("LPT"))
            .is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

fn stage_runtime(
    archive: &Path,
    runtime: &Path,
    selection: &Selection,
    size: u64,
    target: Platform,
) -> Result<(), String> {
    let file = verify_archive(archive, selection, size)?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|error| format!("无法打开引擎目录包。{error}"))?;
    if archive.len() > 15_000 {
        return Err("引擎目录包中文件数量超出预期".into());
    }
    fs::create_dir(runtime).map_err(file_error)?;
    let mut expanded = 0u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| format!("无法读取引擎目录包。{error}"))?;
        if entry.is_symlink() || entry.enclosed_name().is_none() {
            return Err("引擎目录包包含无效文件类型".into());
        }
        let name = std::str::from_utf8(entry.name_raw()).map_err(|_| "引擎目录包名称无效")?;
        let relative_path = archive_path(name, target)?;
        let destination = runtime.join(&relative_path);
        if entry.is_dir() {
            fs::create_dir_all(&destination).map_err(file_error)?;
            continue;
        }
        if !entry.is_file() {
            return Err("引擎目录包包含无效文件类型".into());
        }
        let bytes = entry.size();
        expanded = expanded
            .checked_add(bytes)
            .filter(|total| *total <= MAX_EXPANDED)
            .ok_or("引擎目录包解压大小超出预期")?;
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent).map_err(file_error)?;
        }
        let mut output = File::create_new(&destination).map_err(file_error)?;
        #[cfg(unix)]
        let is_executable = entry.unix_mode().is_some_and(|mode| mode & 0o100 != 0)
            || relative_path == Path::new(target.executable);
        let written = io::copy(&mut entry.take(bytes + 1), &mut output).map_err(file_error)?;
        if written != bytes {
            return Err("引擎目录包条目大小不符".into());
        }
        output.flush().map_err(file_error)?;
        #[cfg(unix)]
        if is_executable {
            use std::os::unix::fs::PermissionsExt;
            output
                .set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(file_error)?;
        }
    }
    if !runtime.join(target.executable).is_file() || !runtime.join("_internal").is_dir() {
        return Err("引擎目录包缺少可执行程序或运行库".into());
    }
    fs::write(runtime.join(".archive-sha256"), &selection.sha256).map_err(file_error)
}

#[tauri::command]
pub async fn engine_update_info(
    updater: State<'_, EngineUpdater>,
    queue: State<'_, Queue>,
) -> Result<EngineInfo, String> {
    Ok(updater.info(&queue).await)
}

#[tauri::command]
pub async fn check_engine_update(
    channel: ReleaseChannel,
    updater: State<'_, EngineUpdater>,
    queue: State<'_, Queue>,
) -> Result<AvailableRelease, UpdateError> {
    let target = platform().ok_or("当前系统和架构不支持应用内引擎更新")?;
    let current = updater.info(&queue).await;
    let CachedRelease {
        release,
        checked_at,
        ..
    } = updater
        .checked_release(channel, async {
            latest(&client(&queue.settings().connection)?, channel, target).await
        })
        .await?;
    let can_install = can_install(&current, &release.selection);
    Ok(AvailableRelease {
        version: release.selection.version,
        channel,
        bytes: release.asset.size,
        can_install,
        checked_at,
    })
}

#[tauri::command]
pub async fn install_engine_update(
    channel: ReleaseChannel,
    version: String,
    on_progress: Channel<UpdateProgress>,
    updater: State<'_, EngineUpdater>,
    queue: State<'_, Queue>,
) -> Result<EngineInfo, UpdateError> {
    let _guard = updater
        .installing
        .try_lock()
        .map_err(|_| "已有引擎更新正在进行")?;
    let target = platform().ok_or("当前系统和架构不支持应用内引擎更新")?;
    let current = updater.info(&queue).await;
    let client = client(&queue.settings().connection)?;
    let release = updater
        .checked_release(channel, latest(&client, channel, target))
        .await?
        .release;
    if release.selection.version != version {
        return Err("官方发布版本已变化，请重新检查更新".into());
    }
    if !can_install(&current, &release.selection) {
        return Ok(current);
    }
    updater
        .install(&client, release, target, |progress| {
            let _ = on_progress.send(progress);
        })
        .await?;
    Ok(updater.info(&queue).await)
}

#[tauri::command]
pub async fn restore_engine(
    updater: State<'_, EngineUpdater>,
    queue: State<'_, Queue>,
) -> Result<EngineInfo, String> {
    let _guard = updater
        .installing
        .try_lock()
        .map_err(|_| "已有引擎更新正在进行")?;
    match fs::remove_file(updater.directory.join("active.json")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(file_error(error)),
    }
    Ok(updater.info(&queue).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "e76a8f64e60c37794cb4beccdbb6d58a2bffd0c4a9eef24eaa8c4ef5a40bc82d";
    const VERSION: &str = "2026.11.19.232656";
    const MAC: Platform = Platform {
        archive: "yt-dlp_macos.zip",
        source_executable: "yt-dlp_macos",
        executable: "yt-dlp",
    };

    fn metadata() -> GithubRelease {
        GithubRelease {
            tag_name: VERSION.into(),
            draft: false,
            immutable: true,
            assets: vec![GithubAsset {
                name: MAC.archive.into(),
                size: 54_185_153,
                state: "uploaded".into(),
                digest: Some(format!("sha256:{DIGEST}")),
                browser_download_url: format!(
                    "https://github.com/yt-dlp/yt-dlp-nightly-builds/releases/download/{VERSION}/{}",
                    MAC.archive
                ),
            }],
        }
    }

    fn test_directory() -> tempfile::TempDir {
        match std::env::var_os("QD_ENGINE_TEST_ROOT") {
            Some(path) => tempfile::tempdir_in(path).unwrap(),
            None => tempfile::tempdir().unwrap(),
        }
    }

    #[tokio::test]
    async fn github_rate_limit_responses_keep_retry_time_and_do_not_mislabel_forbidden() {
        let reset = now_seconds() + 900;
        let cases = [
            (
                "403 Forbidden",
                format!("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n"),
                "{}",
                Some(reset),
            ),
            (
                "429 Too Many Requests",
                "Retry-After: 90\r\n".to_owned(),
                "{}",
                Some(90),
            ),
            (
                "403 Forbidden",
                String::new(),
                r#"{"message":"You have exceeded a secondary rate limit."}"#,
                Some(60),
            ),
            (
                "403 Forbidden",
                "X-RateLimit-Remaining: 50\r\n".to_owned(),
                r#"{"message":"Forbidden"}"#,
                None,
            ),
        ];
        let expectations = cases.each_ref().map(|case| case.3);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (status, headers, body, _) in cases {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(&mut stream);
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut reader, &mut line).unwrap() > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                write!(stream, "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let client = Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        for expected in expectations {
            let before = now_seconds();
            let response = client.get(&url).send().await.unwrap();
            let failure = read_release(response, ReleaseChannel::Nightly, MAC)
                .await
                .err()
                .unwrap();
            if let Some(seconds) = expected.filter(|seconds| *seconds < 100) {
                assert!((before + seconds..=now_seconds() + seconds)
                    .contains(&failure.retry_at.unwrap()));
            } else {
                assert_eq!(failure.retry_at, expected);
            }
            assert_eq!(
                failure.message.contains("当前引擎仍可使用"),
                expected.is_some()
            );
        }
        server.join().unwrap();
    }

    #[tokio::test]
    async fn checked_release_is_reused_and_an_update_cooldown_survives_restart() {
        let data = tempfile::tempdir().unwrap();
        let updater = EngineUpdater::new(data.path());
        let channel = ReleaseChannel::Nightly;
        let initial = updater
            .checked_release(channel, async {
                Ok(validate_release(metadata(), channel, MAC).unwrap())
            })
            .await
            .unwrap();
        let retry_at = now_seconds() + 120;
        let other_channel = updater
            .checked_release(ReleaseChannel::Stable, async {
                Err(UpdateError::rate_limit(retry_at))
            })
            .await
            .err()
            .unwrap();
        assert_eq!(other_channel.retry_at, Some(retry_at));
        let cached = updater
            .checked_release(channel, async {
                panic!("installing a recently verified release should not fetch its metadata twice")
            })
            .await
            .unwrap();
        assert_eq!(cached.checked_at, initial.checked_at);
        assert_eq!(cached.release.selection.version, VERSION);

        let replacement = EngineUpdater::new(data.path());
        let throttled = replacement
            .checked_release(channel, async {
                panic!("a restart should honor the GitHub cooldown")
            })
            .await
            .err()
            .unwrap();
        assert_eq!(throttled.retry_at, Some(retry_at));
        updater.releases.lock().await[0].fetched = Instant::now() - METADATA_LIFETIME;
        let expired = updater
            .checked_release(channel, async { panic!("GitHub cooldown is active") })
            .await
            .err()
            .unwrap();
        assert_eq!(expired.retry_at, Some(retry_at));
        replacement.retry_at.store(now_seconds(), Ordering::Relaxed);
        assert!(replacement
            .checked_release(channel, async {
                Ok(validate_release(metadata(), channel, MAC).unwrap())
            })
            .await
            .is_ok());
    }

    #[test]
    fn official_release_must_have_an_immutable_matching_asset() {
        assert!(validate_release(metadata(), ReleaseChannel::Nightly, MAC).is_ok());
        assert!(validate_release(metadata(), ReleaseChannel::Stable, MAC).is_err());
        let mut release = metadata();
        release.immutable = false;
        assert!(validate_release(release, ReleaseChannel::Nightly, MAC).is_err());
        let mut release = metadata();
        release.assets[0].digest = Some("sha256:bad".into());
        assert!(validate_release(release, ReleaseChannel::Nightly, MAC).is_err());
        let mut release = metadata();
        release.assets[0]
            .browser_download_url
            .push_str("?redirect=elsewhere");
        assert!(validate_release(release, ReleaseChannel::Nightly, MAC).is_err());
    }

    #[test]
    fn update_keeps_newer_version_unless_switching_channels() {
        let mut selection = validate_release(metadata(), ReleaseChannel::Nightly, MAC)
            .unwrap()
            .selection;
        let info = EngineInfo {
            version: Some(VERSION.into()),
            channel: Some(ReleaseChannel::Nightly),
            supported: true,
            retry_at: None,
        };
        assert!(!can_install(&info, &selection));
        selection.version = "2026.10.26".into();
        assert!(!can_install(&info, &selection));
        selection.channel = ReleaseChannel::Stable;
        assert!(can_install(&info, &selection));
    }

    #[test]
    fn runtime_paths_are_limited_to_the_expected_layout() {
        assert_eq!(
            archive_path("yt-dlp_macos", MAC).unwrap(),
            Path::new("yt-dlp")
        );
        assert_eq!(
            archive_path("_internal/cert.pem", MAC).unwrap(),
            Path::new("_internal/cert.pem")
        );
        for name in [
            "../x",
            "/tmp/x",
            "_internal/../x",
            "C:\\temp\\p",
            "_internal/a:stream",
            "_internal//x",
            "unknown",
        ] {
            assert!(archive_path(name, MAC).is_err(), "accepted {name}");
        }
    }

    #[test]
    fn size_or_digest_mismatch_leaves_active_selection_untouched() {
        let data = test_directory();
        let updater = EngineUpdater::new(data.path());
        fs::create_dir_all(&updater.directory).unwrap();
        let release = validate_release(metadata(), ReleaseChannel::Nightly, MAC).unwrap();
        updater.select(&release.selection).unwrap();
        let corrupt = data.path().join("corrupt.zip");
        fs::write(&corrupt, b"not an archive").unwrap();
        let next = data.path().join("extract");
        assert!(stage_runtime(&corrupt, &next, &release.selection, 14, MAC).is_err());
        assert!(stage_runtime(&corrupt, &next, &release.selection, 1, MAC).is_err());
        assert!(!next.exists());
        assert_eq!(read_selection(&updater.directory).unwrap().version, VERSION);
    }

    #[cfg(all(
        target_os = "macos",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))]
    #[tokio::test]
    #[ignore = "requires the pinned official nightly archive via QD_TEST_ENGINE_ARCHIVE"]
    async fn official_archive_can_be_selected_and_restored() {
        let data = test_directory();
        let updater = EngineUpdater::new(data.path());
        fs::create_dir_all(&updater.directory).unwrap();
        let local_archive =
            std::env::var_os("QD_TEST_ENGINE_ARCHIVE").expect("official archive path");
        let release = validate_release(metadata(), ReleaseChannel::Nightly, MAC).unwrap();
        let selection = release.selection;
        let destination = updater.directory.join(selection.directory_name());
        stage_runtime(
            Path::new(&local_archive),
            &destination,
            &selection,
            release.asset.size,
            MAC,
        )
        .unwrap();
        verify_version(&destination.join(MAC.executable), VERSION)
            .await
            .unwrap();
        updater.select(&selection).unwrap();
        let tools = crate::engine::Tools::discover(
            &data.path().join("resources"),
            data.path().join("engine-cache"),
        );
        assert_eq!(
            tools.yt_dlp_path(),
            Some(destination.join(MAC.executable).as_path())
        );
        // A restore switches where new workers resolve the engine, even if the override is in use.
        fs::remove_file(updater.directory.join("active.json")).unwrap();
        assert!(destination.join(MAC.executable).is_file());
        assert_ne!(tools.refreshed().yt_dlp_path(), tools.yt_dlp_path());
    }

    #[tokio::test]
    #[ignore = "downloads the latest public GitHub nightly to verify the whole engine updater"]
    async fn install_nightly_from_github() {
        let Some(target) = platform() else { return };
        let data = test_directory();
        let updater = EngineUpdater::new(data.path());
        let client = client(&Connection::default()).unwrap();
        let release = latest(&client, ReleaseChannel::Nightly, target)
            .await
            .unwrap();
        let version = release.selection.version.clone();
        let stages = std::sync::Mutex::new(Vec::new());
        updater
            .install(&client, release, target, |event| {
                let mut stages = stages.lock().unwrap();
                if stages.last() != Some(&event.phase) {
                    stages.push(event.phase);
                }
            })
            .await
            .unwrap();
        assert_eq!(stages.into_inner().unwrap(), ["downloading", "verifying"]);
        assert_eq!(
            executable_version(&active_runtime(data.path()).unwrap())
                .await
                .unwrap(),
            version
        );
    }

    #[test]
    #[ignore = "requires the pinned official Windows archive via QD_TEST_WINDOWS_ENGINE_ARCHIVE"]
    fn official_windows_archive_layout_can_be_staged() {
        let data = test_directory();
        let archive = std::env::var_os("QD_TEST_WINDOWS_ENGINE_ARCHIVE")
            .expect("official Windows archive path");
        let target = Platform {
            archive: "yt-dlp_win.zip",
            source_executable: "yt-dlp.exe",
            executable: "yt-dlp.exe",
        };
        let selection = Selection {
            channel: ReleaseChannel::Stable,
            version: "2026.11.23".into(),
            sha256: "824860984b96ca01de09f98f7bfd74ed7bbdce72a3340b51af8b9dc5ee037a5f".into(),
            instance: None,
        };
        let destination = data.path().join(selection.directory_name());
        stage_runtime(
            Path::new(&archive),
            &destination,
            &selection,
            23_918_721,
            target,
        )
        .unwrap();
        assert_eq!(
            installed_runtime(data.path(), &selection, target),
            Some(destination.join("yt-dlp.exe"))
        );
        let mut header = [0u8; 2];
        File::open(destination.join("_internal").join("python314.dll"))
            .unwrap()
            .read_exact(&mut header)
            .unwrap();
        assert_eq!(&header, b"MZ");
    }
}
