use crate::{
    connection::Connection,
    queue::Queue,
    transcription::{checked_file, Language, TranscriptionSettings},
};
use reqwest::{header, redirect, Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tauri::State;
use tokio::{io::AsyncWriteExt, sync::watch};

const MODEL_REVISION: &str = "5359861c739e955e79d9a303bcbc70fb988958b1";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Quality {
    Fast,
    Balanced,
    Accurate,
}

struct Model {
    quality: Quality,
    name: &'static str,
    bytes: u64,
    sha256: &'static str,
}

impl Model {
    fn download_url(&self) -> String {
        format!(
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/{MODEL_REVISION}/{}?download=true",
            self.name
        )
    }
}

const MODELS: [Model; 3] = [
    Model {
        quality: Quality::Fast,
        name: "ggml-tiny-q5_1.bin",
        bytes: 32_152_673,
        sha256: "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
    },
    Model {
        quality: Quality::Balanced,
        name: "ggml-base-q5_1.bin",
        bytes: 59_707_625,
        sha256: "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
    },
    Model {
        quality: Quality::Accurate,
        name: "ggml-small-q5_1.bin",
        bytes: 190_085_487,
        sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    },
];

impl Quality {
    fn model(self) -> &'static Model {
        match self {
            Self::Fast => &MODELS[0],
            Self::Balanced => &MODELS[1],
            Self::Accurate => &MODELS[2],
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    quality: Quality,
    downloaded: u64,
    total: u64,
    checking: bool,
}

struct Operation {
    progress: Progress,
    cancel: watch::Sender<bool>,
}

#[derive(Clone, Serialize)]
struct DownloadFailure {
    quality: Quality,
    message: String,
}

#[derive(Default)]
struct InstallState {
    operation: Option<Operation>,
    failure: Option<DownloadFailure>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Choice {
    quality: Quality,
    bytes: u64,
    download_url: String,
    installed: bool,
    partial_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetupStatus {
    bundled_executable: Option<String>,
    choices: Vec<Choice>,
    active: Option<Quality>,
    configuration_error: Option<String>,
    progress: Option<Progress>,
    download_failure: Option<DownloadFailure>,
}

pub(crate) struct Installer {
    directory: PathBuf,
    executable: Option<PathBuf>,
    state: Mutex<InstallState>,
}

struct Running<'a> {
    installer: &'a Installer,
    failure: Option<DownloadFailure>,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = self
            .installer
            .state
            .lock()
            .expect("transcription installer lock");
        state.operation = None;
        state.failure = self.failure.take();
    }
}

impl Installer {
    pub(crate) fn new(data_dir: &Path, resources: &Path) -> Self {
        let name = format!("whisper-cli{}", std::env::consts::EXE_SUFFIX);
        let bundled = |tools: PathBuf| tools.join("whisper-runtime").join(&name);
        let executable = bundled(resources.join("tools"));
        #[cfg(debug_assertions)]
        let executable = if executable.is_file() {
            executable
        } else {
            bundled(Path::new(env!("CARGO_MANIFEST_DIR")).join("bundled"))
        };
        Self {
            directory: data_dir.join("transcription-models"),
            executable: executable.is_file().then_some(executable),
            state: Mutex::default(),
        }
    }

    fn status(&self, settings: &TranscriptionSettings) -> SetupStatus {
        let bundled = self.bundled_executable();
        let active = if bundled.is_some()
            && settings.executable.as_deref().map(Path::new) == bundled
        {
            settings.model.as_deref().map(Path::new).and_then(|path| {
                MODELS
                    .iter()
                    .find(|model| self.directory.join(model.name) == path && same_size(path, model))
                    .map(|model| model.quality)
            })
        } else {
            None
        };
        let (progress, download_failure) = {
            let state = self.state.lock().expect("transcription installer lock");
            (
                state.operation.as_ref().map(|job| job.progress.clone()),
                state.failure.clone(),
            )
        };
        SetupStatus {
            bundled_executable: bundled.map(|path| path.to_string_lossy().into_owned()),
            choices: MODELS
                .iter()
                .map(|model| {
                    let path = self.directory.join(model.name);
                    let installed = same_size(&path, model);
                    Choice {
                        quality: model.quality,
                        bytes: model.bytes,
                        download_url: model.download_url(),
                        installed,
                        partial_bytes: if installed {
                            0
                        } else {
                            partial_size(&partial_path(&path), model)
                        },
                    }
                })
                .collect(),
            active,
            configuration_error: settings.validate().err(),
            progress,
            download_failure,
        }
    }

    fn bundled_executable(&self) -> Option<&Path> {
        self.executable.as_deref().filter(|path| path.is_file())
    }

    pub(crate) fn restore_bundled_settings(&self, queue: &Queue) -> Result<(), String> {
        let mut settings = queue.settings().transcription;
        let (Some(bundled), Some(saved), Some(model)) = (
            self.bundled_executable(),
            settings.executable.as_deref().map(Path::new),
            settings.model.as_deref().map(Path::new),
        ) else {
            return Ok(());
        };
        let needs_rebind = match settings.use_bundled {
            Some(true) => saved != bundled,
            Some(false) => false,
            // Older versions recorded only the path. An obsolete bundle path paired
            // with a model in the app's cache identifies a managed installation.
            None => {
                saved == bundled
                    || (!saved.is_file()
                        && bundled.file_name().is_some_and(|name| {
                            saved.ends_with(Path::new("tools/whisper-runtime").join(name))
                        })
                        && MODELS
                            .iter()
                            .any(|preset| self.directory.join(preset.name) == model))
            }
        };
        if !needs_rebind {
            return Ok(());
        }
        settings.executable = Some(bundled.to_string_lossy().into_owned());
        settings.use_bundled = Some(true);
        if settings.validate().is_err() {
            return Ok(());
        }
        queue.set_transcription_settings(settings)
    }

    fn begin(&self, model: &'static Model) -> Result<(Running<'_>, watch::Receiver<bool>), String> {
        let mut state = self.state.lock().expect("transcription installer lock");
        if state.operation.is_some() {
            return Err("正在准备另一个转写模型".into());
        }
        let (cancel, signal) = watch::channel(false);
        state.failure = None;
        state.operation = Some(Operation {
            progress: Progress {
                quality: model.quality,
                downloaded: 0,
                total: model.bytes,
                checking: true,
            },
            cancel,
        });
        Ok((
            Running {
                installer: self,
                failure: None,
            },
            signal,
        ))
    }

    fn update(&self, downloaded: u64, checking: bool) {
        if let Some(job) = self
            .state
            .lock()
            .expect("transcription installer lock")
            .operation
            .as_mut()
        {
            job.progress.downloaded = downloaded;
            job.progress.checking = checking;
        }
    }

    async fn download(
        &self,
        model: &'static Model,
        path: &Path,
        client: &Client,
        url: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<bool, String> {
        let partial = partial_path(path);
        let mut downloaded = partial_size(&partial, model);
        if downloaded == 0 {
            remove_partial(&partial)?;
        }
        if downloaded < model.bytes {
            self.update(downloaded, false);
            let request = |offset| {
                let request = client.get(url);
                if offset > 0 {
                    request.header(header::RANGE, format!("bytes={offset}-"))
                } else {
                    request
                }
                .send()
            };
            let mut response = tokio::select! {
                biased;
                _ = cancel.changed() => return Ok(false),
                response = async {
                    let response = match request(downloaded).await {
                        Err(error) if error.is_connect() || error.is_timeout() => {
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            request(downloaded).await
                        }
                        result => result,
                    }?;
                    if downloaded > 0 && response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
                        request(0).await
                    } else {
                        Ok(response)
                    }
                } => response.and_then(reqwest::Response::error_for_status).map_err(network_error)?,
            };
            match response.status() {
                StatusCode::OK => downloaded = 0,
                StatusCode::PARTIAL_CONTENT if downloaded > 0 => {
                    let expected =
                        format!("bytes {downloaded}-{}/{}", model.bytes - 1, model.bytes);
                    if response
                        .headers()
                        .get(header::CONTENT_RANGE)
                        .and_then(|range| range.to_str().ok())
                        != Some(expected.as_str())
                    {
                        return Err("模型服务器返回了错误的续传范围，请稍后重试".into());
                    }
                }
                _ => return Err("模型服务器返回了意外的下载响应，请稍后重试".into()),
            }
            if response
                .content_length()
                .is_some_and(|bytes| bytes != model.bytes - downloaded)
            {
                return Err("转写模型的下载大小与预期不符".into());
            }
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .append(downloaded > 0)
                .truncate(downloaded == 0)
                .open(&partial)
                .await
                .map_err(write_error)?;
            self.update(downloaded, false);
            loop {
                let chunk = tokio::select! {
                    biased;
                    _ = cancel.changed() => {
                        file.flush().await.map_err(write_error)?;
                        return Ok(false);
                    }
                    chunk = response.chunk() => chunk,
                };
                let Some(chunk) = chunk.map_err(network_error)? else {
                    break;
                };
                if chunk.len() as u64 > model.bytes - downloaded {
                    return Err("转写模型超过预期大小".into());
                }
                file.write_all(&chunk).await.map_err(write_error)?;
                file.flush().await.map_err(write_error)?;
                downloaded += chunk.len() as u64;
                self.update(downloaded, false);
            }
            file.sync_all().await.map_err(write_error)?;
        }
        if downloaded != model.bytes {
            return Err("转写模型下载中断，请继续下载".into());
        }
        self.update(downloaded, true);
        let candidate = partial.clone();
        let valid = tokio::select! {
            biased;
            _ = cancel.changed() => return Ok(false),
            result = tauri::async_runtime::spawn_blocking(move || verified(&candidate, model)) =>
                result.map_err(|_| "无法核对转写模型")?,
        };
        if !valid {
            remove_partial(&partial)?;
            return Err("转写模型未通过完整性校验，请重试".into());
        }
        if *cancel.borrow() {
            return Ok(false);
        }
        fs::rename(partial, path).map_err(write_error)?;
        Ok(true)
    }
}

fn partial_path(path: &Path) -> PathBuf {
    path.with_extension("bin.part")
}

fn partial_size(path: &Path, model: &Model) -> u64 {
    fs::symlink_metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file() && metadata.len() <= model.bytes)
        .map_or(0, |metadata| metadata.len())
}

fn remove_partial(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(write_error(error)),
    }
}

fn same_size(path: &Path, model: &Model) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == model.bytes)
}

fn validate_bundled_model(path: &Path) -> Result<(), String> {
    checked_file(path, "Whisper 模型")?;
    let mut magic = [0; 4];
    let mut model = File::open(path).map_err(|error| format!("无法读取 Whisper 模型。{error}"))?;
    if model.read_exact(&mut magic).is_ok() && magic == *b"lmgg" {
        return Ok(());
    }
    Err("请选择 whisper.cpp 使用的 GGML 模型文件（通常名为 ggml-*.bin）。".into())
}

fn verified(path: &Path, model: &Model) -> bool {
    if !same_size(path, model) {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buffer = [0u8; 64 * 1024];
    let mut hash = Sha256::new();
    let mut bytes = 0;
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                bytes += count as u64;
                hash.update(&buffer[..count]);
            }
            Err(_) => return false,
        }
        if bytes > model.bytes {
            return false;
        }
    }
    bytes == model.bytes && hex::encode(hash.finalize()) == model.sha256
}

fn client(connection: &Connection) -> Result<Client, String> {
    let mut builder = Client::builder()
        .user_agent(concat!("QuickDownload/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(45))
        .redirect(redirect::Policy::custom(|attempt| {
            let official_host = attempt.url().host_str().is_some_and(|host| {
                matches!(
                    host,
                    "huggingface.co"
                        | "cas-bridge.xethub.hf.co"
                        | "cdn-lfs.huggingface.co"
                        | "cdn-lfs.hf.co"
                ) || host.ends_with(".cdn.hf.co")
            });
            if attempt.previous().len() >= 5 || attempt.url().scheme() != "https" || !official_host
            {
                attempt.error("unexpected Whisper model redirect")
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

fn network_error(error: reqwest::Error) -> String {
    if let Some(status) = error.status() {
        format!("模型下载服务暂时无法访问（HTTP {status}）")
    } else if error.is_timeout() {
        "下载转写模型超时，请重试".into()
    } else if error.is_redirect() {
        "无法验证转写模型的下载地址，请稍后重试".into()
    } else {
        "无法下载转写模型，请检查网络后重试".into()
    }
}

fn write_error(error: std::io::Error) -> String {
    format!("无法保存转写模型。{error}")
}

#[tauri::command]
pub(crate) fn transcription_setup(
    installer: State<'_, Installer>,
    queue: State<'_, Queue>,
) -> SetupStatus {
    installer.status(&queue.settings().transcription)
}

#[tauri::command]
pub(crate) fn cancel_transcription_model(installer: State<'_, Installer>) {
    if let Some(job) = installer
        .state
        .lock()
        .expect("transcription installer lock")
        .operation
        .as_ref()
    {
        job.cancel.send_replace(true);
    }
}

#[tauri::command]
pub(crate) fn apply_transcription_settings(
    installer: State<'_, Installer>,
    queue: State<'_, Queue>,
    settings: TranscriptionSettings,
) -> Result<TranscriptionSettings, String> {
    apply_settings(&installer, &queue, settings)
}

fn apply_settings(
    installer: &Installer,
    queue: &Queue,
    mut settings: TranscriptionSettings,
) -> Result<TranscriptionSettings, String> {
    let mut state = installer
        .state
        .lock()
        .expect("transcription installer lock");
    if state.operation.is_some() {
        return Err("请等当前模型准备完成后再切换转写配置".into());
    }
    if settings.model.is_some() && settings.executable.is_none() {
        settings.executable = installer
            .bundled_executable()
            .map(|path| path.to_string_lossy().into_owned());
    }
    settings.use_bundled = None;
    if let (Some(executable), Some(model)) = (&settings.executable, &settings.model) {
        let use_bundled = installer.bundled_executable() == Some(Path::new(executable));
        if use_bundled {
            validate_bundled_model(Path::new(model))?;
        }
        settings.use_bundled = Some(use_bundled);
    }
    queue.set_transcription_settings(settings.clone())?;
    state.failure = None;
    Ok(settings)
}

#[tauri::command]
pub(crate) async fn install_transcription_model(
    installer: State<'_, Installer>,
    queue: State<'_, Queue>,
    quality: Quality,
    language: Language,
) -> Result<Option<TranscriptionSettings>, String> {
    install_model(&installer, &queue, quality, language).await
}

async fn install_model(
    installer: &Installer,
    queue: &Queue,
    quality: Quality,
    language: Language,
) -> Result<Option<TranscriptionSettings>, String> {
    let executable = installer
        .bundled_executable()
        .ok_or("安装包中缺少转写组件，可手动选择本地程序")?;
    let model = quality.model();
    let (mut running, cancelled) = installer.begin(model)?;
    let result = activate_model(installer, queue, model, executable, language, cancelled).await;
    if let Err(message) = &result {
        running.failure = Some(DownloadFailure {
            quality,
            message: message.clone(),
        });
    }
    result
}

async fn activate_model(
    installer: &Installer,
    queue: &Queue,
    model: &'static Model,
    executable: &Path,
    language: Language,
    mut cancelled: watch::Receiver<bool>,
) -> Result<Option<TranscriptionSettings>, String> {
    fs::create_dir_all(&installer.directory).map_err(write_error)?;
    let path = installer.directory.join(model.name);
    let verify_path = path.clone();
    let connection = queue.settings().connection;
    let already_installed = tokio::select! {
        biased;
        _ = cancelled.changed() => return Ok(None),
        result = tauri::async_runtime::spawn_blocking(move || verified(&verify_path, model)) =>
            result.map_err(|_| "无法核对转写模型")?,
    };
    if !already_installed {
        let client = client(&connection)?;
        let url = model.download_url();
        if !installer
            .download(model, &path, &client, &url, &mut cancelled)
            .await?
        {
            return Ok(None);
        }
    }
    if *cancelled.borrow() {
        return Ok(None);
    }
    let settings = TranscriptionSettings {
        executable: Some(executable.to_string_lossy().into_owned()),
        model: Some(path.to_string_lossy().into_owned()),
        language,
        use_bundled: Some(true),
    };
    queue.set_transcription_settings(settings.clone())?;
    Ok(Some(settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Tools,
        model::{FolderBy, Settings},
        transcription,
    };
    use std::{io::Write, net::TcpListener, thread};

    static FIXTURE_MODEL: Model = Model {
        quality: Quality::Fast,
        name: "fixture.bin",
        bytes: 18,
        sha256: "7499ab0e469c9fef55a09df96b4527e0840fa3ed1d9779b5b4921d0ff9d259ff",
    };
    const FIXTURE_CONTENT: &[u8] = b"lmgg-model-fixture";

    fn serve_model(response: &'static [u8]) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream.write_all(response).unwrap();
            String::from_utf8(request).unwrap().to_ascii_lowercase()
        });
        (url, server)
    }

    #[test]
    fn interrupted_model_download_is_resumed_and_verified() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let installer = Installer::new(directory.path(), directory.path());
            let model = &FIXTURE_MODEL;
            let path = directory.path().join(model.name);
            let partial = partial_path(&path);
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let (_running, mut cancel) = installer.begin(model).unwrap();
            let (url, server) = serve_model(
                b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\nlmgg-model",
            );
            assert!(installer
                .download(model, &path, &client, &url, &mut cancel)
                .await
                .is_err());
            assert!(!server.join().unwrap().contains("range:"));
            assert!(!path.exists());
            assert_eq!(fs::read(&partial).unwrap(), &FIXTURE_CONTENT[..10]);

            let (url, server) = serve_model(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 10-17/18\r\nContent-Length: 8\r\nConnection: close\r\n\r\n-fixture");
            assert!(installer
                .download(model, &path, &client, &url, &mut cancel)
                .await
                .unwrap());
            assert!(server.join().unwrap().contains("\r\nrange: bytes=10-\r\n"));
            assert_eq!(fs::read(&path).unwrap(), FIXTURE_CONTENT);
            assert!(!partial.exists());
        });
    }

    #[test]
    fn model_download_handles_range_ignored_and_rejects_corrupt_bytes() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let installer = Installer::new(directory.path(), directory.path());
            let model = &FIXTURE_MODEL;
            let path = directory.path().join(model.name);
            let partial = partial_path(&path);
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let (_running, mut cancel) = installer.begin(model).unwrap();
            fs::write(&partial, b"bad prefix").unwrap();
            let (url, server) = serve_model(b"HTTP/1.1 200 OK\r\nContent-Length: 18\r\nConnection: close\r\n\r\nlmgg-model-fixture");
            assert!(installer
                .download(model, &path, &client, &url, &mut cancel)
                .await
                .unwrap());
            assert!(server.join().unwrap().contains("\r\nrange: bytes=10-\r\n"));
            assert_eq!(fs::read(&path).unwrap(), FIXTURE_CONTENT);

            fs::write(&partial, [0; 18]).unwrap();
            assert!(installer
                .download(model, &path, &client, &url, &mut cancel)
                .await
                .unwrap_err()
                .contains("完整性校验"));
            assert_eq!(fs::read(&path).unwrap(), FIXTURE_CONTENT);
            assert!(!partial.exists());
        });
    }

    #[test]
    fn local_model_activates_and_follows_the_bundled_program_after_a_move() {
        let directory = tempfile::tempdir().unwrap();
        let resources = directory.path().join("resources");
        let bundle = resources.join("tools").join("whisper-runtime");
        fs::create_dir_all(&bundle).unwrap();
        let executable = bundle.join(format!("whisper-cli{}", std::env::consts::EXE_SUFFIX));
        fs::write(&executable, b"test executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let installer = Installer::new(directory.path(), &resources);
        let model = directory.path().join("local.bin");
        let settings = Settings {
            destination: directory.path().to_string_lossy().into_owned(),
            concurrency: 2,
            folder_by: FolderBy::Flat,
            connection: Connection::default(),
            transcription: TranscriptionSettings::default(),
        };
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let database = directory.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let local = TranscriptionSettings {
            model: Some(model.to_string_lossy().into_owned()),
            language: Language::Zh,
            ..Default::default()
        };
        assert!(apply_settings(&installer, &queue, local.clone()).is_err());
        assert!(!queue.settings().transcription.is_configured());

        fs::write(&model, b"not a whisper model").unwrap();
        assert!(apply_settings(&installer, &queue, local.clone())
            .unwrap_err()
            .contains("GGML"));
        assert!(!queue.settings().transcription.is_configured());

        fs::write(&model, b"lmggtest model").unwrap();
        let (running, _) = installer.begin(Quality::Balanced.model()).unwrap();
        assert!(apply_settings(&installer, &queue, local.clone()).is_err());
        drop(running);
        let applied = apply_settings(&installer, &queue, local.clone()).unwrap();
        assert_eq!(applied.executable.as_deref(), executable.to_str());
        assert_eq!(applied.use_bundled, Some(true));
        assert!(installer.status(&applied).active.is_none());

        fs::write(&installer.directory, b"blocked model folder").unwrap();
        let error = tauri::async_runtime::block_on(install_model(
            &installer,
            &queue,
            Quality::Balanced,
            Language::En,
        ))
        .unwrap_err();
        assert!(error.contains("无法保存转写模型"));
        let saved = queue.settings().transcription;
        assert_eq!(saved.model, local.model);
        assert_eq!(saved.language, Language::Zh);
        let status = installer.status(&saved);
        assert!(status.progress.is_none());
        let failure = status.download_failure.unwrap();
        assert_eq!(failure.quality, Quality::Balanced);
        assert_eq!(failure.message, error);
        apply_settings(&installer, &queue, local.clone()).unwrap();
        assert!(installer.status(&saved).download_failure.is_none());
        fs::remove_file(&installer.directory).unwrap();

        drop(queue);
        let moved_resources = directory.path().join("moved");
        fs::rename(&resources, &moved_resources).unwrap();
        let queue = Queue::open(&database, settings, tools).unwrap();
        let moved_installer = Installer::new(directory.path(), &moved_resources);
        moved_installer.restore_bundled_settings(&queue).unwrap();
        let mut saved = queue.settings().transcription;
        let moved_executable = moved_installer.bundled_executable().unwrap();
        assert_eq!(saved.executable.as_deref(), moved_executable.to_str());
        assert_eq!(saved.model, local.model);
        assert_eq!(saved.language, Language::Zh);
        assert!(moved_installer.status(&saved).configuration_error.is_none());

        fs::remove_file(&model).unwrap();
        assert!(moved_installer.status(&saved).configuration_error.is_some());
        assert_eq!(queue.settings().transcription.model, local.model);

        let managed_model = moved_installer.directory.join(Quality::Fast.model().name);
        fs::create_dir_all(&moved_installer.directory).unwrap();
        File::create(&managed_model)
            .unwrap()
            .set_len(Quality::Fast.model().bytes)
            .unwrap();
        saved.model = Some(managed_model.to_string_lossy().into_owned());
        saved.use_bundled = None;
        queue.set_transcription_settings(saved.clone()).unwrap();

        let final_resources = directory.path().join("final");
        fs::rename(&moved_resources, &final_resources).unwrap();
        let final_installer = Installer::new(directory.path(), &final_resources);
        final_installer.restore_bundled_settings(&queue).unwrap();
        let repaired = queue.settings().transcription;
        assert_eq!(repaired.use_bundled, Some(true));
        assert_eq!(repaired.model, saved.model);
        assert_eq!(
            final_installer.status(&repaired).active,
            Some(Quality::Fast)
        );

        let custom_program = executable;
        fs::create_dir_all(custom_program.parent().unwrap()).unwrap();
        fs::copy(
            final_installer.bundled_executable().unwrap(),
            &custom_program,
        )
        .unwrap();
        saved.executable = Some(custom_program.to_string_lossy().into_owned());
        let custom = apply_settings(&final_installer, &queue, saved).unwrap();
        assert_eq!(custom.use_bundled, Some(false));
        fs::remove_file(custom_program).unwrap();
        final_installer.restore_bundled_settings(&queue).unwrap();
        assert_eq!(queue.settings().transcription.executable, custom.executable);
    }

    #[test]
    #[ignore = "downloads the pinned fast model and requires staged whisper-cli, FFmpeg and speech fixture"]
    fn downloads_and_activates_the_official_model_then_transcribes_locally() {
        tauri::async_runtime::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(
                std::env::var_os("QD_TEST_RESOURCES").expect("staged tools directory"),
            );
            let speech =
                PathBuf::from(std::env::var_os("QD_WHISPER_TEST_AUDIO").expect("speech fixture"));
            let installer = Installer::new(directory.path(), &resources);
            let settings = Settings {
                destination: directory.path().to_string_lossy().into_owned(),
                concurrency: 2,
                folder_by: FolderBy::Flat,
                connection: Connection::default(),
                transcription: TranscriptionSettings::default(),
            };
            let database = directory.path().join("queue.sqlite3");
            let tools = Tools::discover(&resources, directory.path().join("cache"));
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            assert!(installer
                .status(&settings.transcription)
                .bundled_executable
                .is_some());
            let configured = install_model(&installer, &queue, Quality::Fast, Language::En)
                .await
                .unwrap()
                .unwrap();
            assert!(verified(
                Path::new(configured.model.as_ref().unwrap()),
                Quality::Fast.model()
            ));
            assert!(
                installer.status(&queue.settings().transcription).active == Some(Quality::Fast)
            );
            drop(queue);
            let queue = Queue::open(&database, settings, tools.clone()).unwrap();
            let configured = queue.settings().transcription;
            assert_eq!(configured.language, Language::En);
            let (_cancel, signal) = watch::channel(false);
            let ffmpeg = tools.ffmpeg_tools().unwrap().0;
            let output = transcription::transcribe(
                &configured,
                ffmpeg,
                &speech,
                &directory.path().join("speech"),
                "srt",
                signal,
            )
            .await
            .unwrap();
            assert!(fs::read_to_string(output).unwrap().contains(" --> "));
        });
    }
}
