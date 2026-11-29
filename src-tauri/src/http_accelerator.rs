use crate::{
    connection::{Connection, IpFamily, RetryDelay},
    engine::Update,
    model::{DownloadOptions, Mode},
    output_inventory::check_directory,
    size_limits::{SizeLimits, SizeScope},
};
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};
use tempfile::{Builder, NamedTempFile, TempDir};
use tokio::process::Command;

mod setup;
pub(crate) use setup::{install, InstallPackage, InstallProgress};

const COMPONENT: &str = "aria2c";
const CONFIG: &str = "aria2-path";
const WORK: &str = ".quickdownload-parallel-http";
const MISSING: &str = "多连接组件尚未就绪。请在「设置 → 下载工具」启用组件，再重试。";

pub(crate) fn local_selection(data: &Path) -> Option<PathBuf> {
    let file = data.join(CONFIG);
    if !fs::symlink_metadata(&file)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= 32_768)
    {
        return None;
    }
    let selected = PathBuf::from(fs::read_to_string(file).ok()?);
    valid_path(&selected).then_some(selected)
}

pub(crate) fn resolve(data: &Path, detected: Option<&Path>) -> Option<PathBuf> {
    local_selection(data)
        .or_else(|| setup::installed(data))
        .or_else(|| detected.map(Path::to_path_buf))
        .filter(|candidate| valid_path(candidate) && candidate.is_file())
}

pub(crate) fn installed(data: &Path) -> Option<PathBuf> {
    setup::installed(data)
}

fn valid_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name == format!("{COMPONENT}{}", std::env::consts::EXE_SUFFIX))
}

pub(crate) async fn set_local(data: &Path, selected: Option<String>) -> Result<(), String> {
    let _operation = setup::lock()?;
    save_local(data, selected).await
}

async fn save_local(data: &Path, selected: Option<String>) -> Result<(), String> {
    let error = |error| format!("无法保存多连接下载组件设置。{error}");
    let Some(path) = selected else {
        return match fs::remove_file(data.join(CONFIG)) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(cause) => Err(error(cause)),
        };
    };
    let path = Path::new(&path);
    verify(path).await?;
    fs::create_dir_all(data).map_err(error)?;
    let mut draft = NamedTempFile::new_in(data).map_err(error)?;
    draft
        .write_all(path.to_str().ok_or("无法读取程序路径。")?.as_bytes())
        .map_err(error)?;
    draft.as_file().sync_all().map_err(error)?;
    draft
        .persist(data.join(CONFIG))
        .map_err(|cause| error(cause.error))?;
    Ok(())
}

struct Features {
    torrent: bool,
    metalink: bool,
}

async fn verify(executable: &Path) -> Result<Features, String> {
    if !valid_path(executable) || !executable.is_file() {
        return Err(format!(
            "请在本机选择 {COMPONENT}{} 程序。",
            std::env::consts::EXE_SUFFIX
        ));
    }
    let mut command = Command::new(executable);
    command
        .arg("--version")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let result = tokio::time::timeout(Duration::from_secs(4), command.output()).await;
    if let Ok(Ok(output)) = result {
        if output.status.success() && output.stdout.starts_with(b"aria2 version ") {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if let Some(features) = stdout
                .lines()
                .find_map(|line| line.strip_prefix("Enabled Features:"))
            {
                let enabled = |target| features.split(',').any(|feature| feature.trim() == target);
                return Ok(Features {
                    torrent: enabled("BitTorrent"),
                    metalink: enabled("Metalink"),
                });
            }
        }
    }
    Err("aria2c 无法在这台电脑启动。请选择与系统架构匹配的程序。".into())
}

pub(crate) fn source_compatible(options: &DownloadOptions, limits: SizeLimits) -> bool {
    (options.wants_video() || options.mode == Mode::Audio)
        && !options.has_clips()
        && options.hls_sections.is_empty()
        && !options.record_live
        && !options.advanced.live_from_start
        && options.advanced.wait_for_video.is_none()
        && options.advanced.chapter_filter().is_none()
        && (limits.scope != SizeScope::Source || limits.is_empty())
        && options.transfer.http_chunk_size_kib.is_none()
        && options.transfer.throttled_rate_kib.is_none()
        && options
            .transfer
            .http_retry_delay
            .is_none_or(|delay| matches!(delay, RetryDelay::Fixed { .. }))
}

pub(crate) fn connection_compatible(connection: &Connection, site: Option<&str>) -> bool {
    let (_, proxy) = connection.network_for(site);
    proxy.is_none_or(|proxy| proxy.starts_with("http://"))
        && (connection.ip_family != IpFamily::Ipv6 || connection.source_address.is_some())
}

pub(crate) struct Active {
    pub directory: PathBuf,
    _plugin: TempDir,
}

pub(crate) async fn configure(
    command: &mut Command,
    staging: &Path,
    executable: Option<&Path>,
    options: &DownloadOptions,
    connection: &Connection,
    site: Option<&str>,
    use_parallel: bool,
) -> Result<Option<Active>, String> {
    let directory = staging.join(WORK);
    let Some(connections) = options.transfer.http_connections.filter(|_| use_parallel) else {
        if options.transfer.http_connections.is_some() && directory.exists() {
            check_directory(&directory, true)?;
            if fs::remove_dir(&directory).is_err() {
                return Err(
                    "此任务已有多连接下载的暂存数据。请恢复原网络设置，或调整下载选项后重新下载。"
                        .into(),
                );
            }
        }
        return Ok(None);
    };
    let error = |error| format!("无法准备多连接下载。{error}");
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
        Err(cause) => return Err(error(cause)),
    }
    check_directory(&directory, true)?;
    let plugin = Builder::new()
        .prefix("quickdownload-http-")
        .tempdir()
        .map_err(error)?;
    let package = plugin
        .path()
        .join("quickdownload/yt_dlp_plugins/postprocessor");
    fs::create_dir_all(&package)
        .and_then(|()| {
            fs::write(
                package.join("quickdownload_http_resume.py"),
                include_str!("http_accelerator.py"),
            )
        })
        .map_err(error)?;
    command
        .env_remove("YTDLP_NO_PLUGINS")
        .env_remove("QD_HTTP_PARALLEL_ERROR")
        .env("LC_ALL", "C")
        .env("QD_HTTP_PARALLEL_WORK", &directory)
        .arg("--plugin-dirs")
        .arg(plugin.path())
        .args([
            "--use-postprocessor",
            "QuickDownloadHttpResume:when=before_dl",
        ]);
    // yt-dlp hands aria2c a temporary cookie jar. Keep it with the worker
    // so the app can remove it even after stopping the subprocess group.
    for variable in ["TMPDIR", "TEMP", "TMP"] {
        command.env(variable, plugin.path());
    }
    let active = Some(Active {
        directory,
        _plugin: plugin,
    });
    let Some(executable) = executable else {
        command.env("QD_HTTP_PARALLEL_ERROR", MISSING);
        return Ok(active);
    };
    let features = match verify(executable).await {
        Ok(features) => features,
        Err(error) => {
            command.env("QD_HTTP_PARALLEL_ERROR", error);
            return Ok(active);
        }
    };
    let mut downloader = OsString::from("http:");
    downloader.push(executable);
    let mut extra = vec![
        format!("--max-connection-per-server={connections}"),
        format!("--split={connections}"),
        format!(
            "--max-tries={}",
            options.transfer.retries.unwrap_or(connection.retries) + 1
        ),
        format!(
            "--timeout={}",
            options
                .transfer
                .socket_timeout_seconds
                .unwrap_or(crate::connection::DEFAULT_SOCKET_TIMEOUT)
        ),
        "--auto-save-interval=1".into(),
        format!("--stop-with-process={}", std::process::id()),
        "--summary-interval=1".into(),
        "--show-console-readout=false".into(),
        "--enable-color=false".into(),
        "--human-readable=false".into(),
        "--no-netrc=true".into(),
    ];
    if features.torrent {
        extra.push("--follow-torrent=false".into());
    }
    if features.metalink {
        extra.push("--follow-metalink=false".into());
    }
    if let Some(RetryDelay::Fixed { seconds }) = options.transfer.http_retry_delay {
        extra.push(format!("--retry-wait={seconds}"));
    }
    if connection.ip_family == IpFamily::Ipv4 {
        extra.push("--disable-ipv6=true".into());
    }
    let (direct, _) = connection.network_for(site);
    if direct {
        for variable in [
            "http_proxy",
            "HTTP_PROXY",
            "https_proxy",
            "HTTPS_PROXY",
            "all_proxy",
            "ALL_PROXY",
        ] {
            command.env_remove(variable);
        }
    }
    command
        .arg("--downloader")
        .arg(downloader)
        .args(["--downloader-args", &format!("aria2c:{}", extra.join(" "))]);
    Ok(active)
}

pub(crate) fn progress(line: &str) -> Option<Update> {
    static STATUS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"^\[#[0-9a-f]+ (\d+)B/(\d+)B(?:\(\d+%\))? CN:\d+ DL:(\d+)B(?: ETA:[^\]]+)?\]",
        )
        .expect("aria2 summary pattern")
    });
    let fields = STATUS.captures(line)?;
    let done = fields[1].parse::<f64>().ok()?;
    let total = fields[2].parse::<f64>().ok()?;
    let speed = fields[3].parse::<f64>().ok()?;
    Some(Update::Transfer {
        progress: (total > 0.0).then(|| (done * 100.0 / total).clamp(0.0, 100.0)),
        speed: (speed > 0.0).then_some(speed),
        eta: (total > done && speed > 0.0).then(|| ((total - done) / speed).ceil()),
        step: None,
    })
}

pub(crate) fn check_finished(directory: &Path) -> Result<(), String> {
    check_directory(directory, true)?;
    let error = |error| format!("无法处理多连接下载的暂存文件。{error}");
    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        if entry.path().extension() == Some(OsStr::new("aria2")) {
            return Err("多连接下载还有分段未保存。请继续下载。".into());
        }
    }
    Ok(())
}

pub(crate) fn response_status(line: &str) -> Option<u16> {
    let (_, status) = line.split_once("The response status is not successful. status=")?;
    let code = status.trim().parse::<u16>().ok()?;
    (400..=599).contains(&code).then_some(code)
}
