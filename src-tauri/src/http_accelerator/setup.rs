use crate::{connection::Connection, output_inventory::check_directory};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Cursor, ErrorKind},
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::Builder;
use tokio::sync::{Mutex, MutexGuard};
use zip::ZipArchive;

const VERSION: &str = "1.37.0";
const BYTES: usize = 2_475_379;
const SHA256: &str = "67d015301eef0b612191212d564c5bb0a14b5b9c4796b76454276a4d28d9b288";
const URL: &str = "https://github.com/aria2/aria2/releases/download/release-1.37.0/aria2-1.37.0-win-64bit-build1.zip";
const ARCHIVE_ROOT: &str = "aria2-1.37.0-win-64bit-build1";
const RUNTIME: &str = "aria2-runtime";
const EXE: &str = "aria2c.exe";
const RUNTIME_FILES: [&str; 5] = ["COPYING", "LICENSE.OpenSSL", "AUTHORS", "README.mingw", EXE];
static OPERATION: Mutex<()> = Mutex::const_new(());

#[derive(Serialize)]
pub(crate) struct InstallPackage {
    version: &'static str,
    bytes: usize,
    url: &'static str,
}

impl InstallPackage {
    pub(crate) fn available() -> Option<Self> {
        cfg!(all(target_os = "windows", target_arch = "x86_64")).then_some(Self {
            version: VERSION,
            bytes: BYTES,
            url: URL,
        })
    }
}

#[derive(Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
pub(crate) enum InstallProgress {
    Downloading { downloaded: usize },
    Checking,
}

pub(super) fn lock() -> Result<MutexGuard<'static, ()>, String> {
    OPERATION
        .try_lock()
        .map_err(|_| "多连接组件正在准备，请稍候。".into())
}

pub(super) fn installed(data: &Path) -> Option<PathBuf> {
    InstallPackage::available()?;
    let parent = data.join(RUNTIME);
    let directory = parent.join(VERSION);
    check_directory(&parent, true).ok()?;
    check_directory(&directory, true).ok()?;
    let executable = directory.join(EXE);
    fs::symlink_metadata(&executable)
        .is_ok_and(|metadata| metadata.is_file())
        .then_some(executable)
}

fn network_error(error: reqwest::Error) -> String {
    match error.status() {
        Some(status) => {
            format!("下载 aria2c 时服务器返回 HTTP {status}。可稍后重试或选用本机程序。")
        }
        None => "无法下载 aria2c。可检查网络和代理，或选用本机程序。".into(),
    }
}

fn write_error(error: io::Error) -> String {
    format!("无法保存多连接组件。{error}")
}

async fn download(
    connection: &Connection,
    progress: &impl Fn(InstallProgress),
) -> Result<Vec<u8>, String> {
    let (direct, proxy) = connection.network_for(Some("github.com"));
    let connection = Connection {
        direct,
        proxy: proxy.map(str::to_owned),
        ..Connection::default()
    };
    let client = crate::engine_update::client(&connection)?;
    progress(InstallProgress::Downloading { downloaded: 0 });
    let mut response = client
        .get(URL)
        .timeout(Duration::from_secs(120))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(network_error)?;
    if response
        .content_length()
        .is_some_and(|length| length != BYTES as u64)
    {
        return Err("aria2c 发布包的大小与预期不符。".into());
    }
    let mut bytes = Vec::with_capacity(BYTES);
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if bytes.len() + chunk.len() > BYTES {
            return Err("aria2c 发布包的大小与预期不符。".into());
        }
        bytes.extend_from_slice(&chunk);
        progress(InstallProgress::Downloading {
            downloaded: bytes.len(),
        });
    }
    Ok(bytes)
}

fn extract(bytes: &[u8], staging: &Path) -> Result<(), String> {
    if bytes.len() != BYTES || hex::encode(Sha256::digest(bytes)) != SHA256 {
        return Err("aria2c 发布包未通过 SHA-256 校验。可重新下载或选用本机程序。".into());
    }
    let zip_error = |error| format!("无法读取 aria2c 发布包。{error}");
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(zip_error)?;
    for name in RUNTIME_FILES {
        let mut entry = archive
            .by_name(&format!("{ARCHIVE_ROOT}/{name}"))
            .map_err(zip_error)?;
        if !entry.is_file() || entry.size() > 6 * 1024 * 1024 {
            return Err("aria2c 发布包的文件结构异常。".into());
        }
        let mut output = File::create(staging.join(name)).map_err(write_error)?;
        io::copy(&mut entry, &mut output).map_err(write_error)?;
        output.sync_all().map_err(write_error)?;
    }
    Ok(())
}

fn prepare_directory(directory: &Path) -> Result<(), String> {
    match fs::create_dir(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => check_directory(directory, true),
        Err(error) => Err(write_error(error)),
    }
}

fn publish(staged: &Path, target: &Path) -> Result<(), String> {
    prepare_directory(target)?;
    // The executable makes this runtime discoverable. Move it into place last.
    for name in RUNTIME_FILES {
        fs::rename(staged.join(name), target.join(name)).map_err(write_error)?;
    }
    Ok(())
}

pub(crate) async fn install(
    data: &Path,
    connection: &Connection,
    progress: impl Fn(InstallProgress),
) -> Result<(), String> {
    if InstallPackage::available().is_none() {
        return Err("本系统可以使用随应用提供或本机已有的多连接组件。".into());
    }
    let _operation = lock()?;
    if let Some(executable) = installed(data) {
        if super::verify(&executable).await.is_ok() {
            return super::save_local(data, None).await;
        }
    }
    fs::create_dir_all(data).map_err(write_error)?;
    let parent = data.join(RUNTIME);
    prepare_directory(&parent)?;
    let working = Builder::new()
        .prefix(".install-")
        .tempdir_in(&parent)
        .map_err(write_error)?;
    let staged = working.path().join("runtime");
    prepare_directory(&staged)?;
    let bytes = download(connection, &progress).await?;
    progress(InstallProgress::Checking);
    extract(&bytes, &staged)?;
    super::verify(&staged.join(EXE)).await?;
    publish(&staged, &parent.join(VERSION))?;
    super::save_local(data, None).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    #[ignore = "requires access to the official GitHub release"]
    fn downloads_verified_windows_aria2_package() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let path = root.path().join("staged");
            prepare_directory(&path).unwrap();
            let received = Mutex::new(Vec::new());
            let bytes = download(
                &Connection {
                    direct: true,
                    ..Connection::default()
                },
                &|progress| {
                    if let InstallProgress::Downloading { downloaded } = progress {
                        received.lock().unwrap().push(downloaded);
                    }
                },
            )
            .await
            .unwrap();
            let received = received.into_inner().unwrap();
            assert_eq!(received.first(), Some(&0));
            assert_eq!(received.last(), Some(&BYTES));
            assert!(received.windows(2).all(|pair| pair[0] <= pair[1]));
            let mut corrupt = bytes.clone();
            corrupt[0] ^= 1;
            assert!(extract(&corrupt, &path).unwrap_err().contains("SHA-256"));
            assert!(fs::read_dir(&path).unwrap().next().is_none());
            extract(&bytes, &path).unwrap();
            let target = root.path().join(VERSION);
            publish(&path, &target).unwrap();
            assert!(RUNTIME_FILES.iter().all(|file| target.join(file).is_file()));
            let executable = fs::read(target.join(EXE)).unwrap();
            assert_eq!(&executable[..2], b"MZ");
            let offset = u32::from_le_bytes(executable[60..64].try_into().unwrap()) as usize;
            assert_eq!(&executable[offset..offset + 6], b"PE\0\0\x64\x86");
        })
    }
}
