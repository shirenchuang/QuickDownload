use crate::{
    batch_media, batch_transcription,
    merge_history_command::HistoryJobs,
    queue::Queue,
    subtitle_translation::{KeyStore, Translator},
    transcription::{self, OutputOptions},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::Metadata,
    time::{Duration, UNIX_EPOCH},
};
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Options {
    output: Output,
    translate_to_chinese: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    bilingual: bool,
}

impl Options {
    pub(crate) fn keep_original_language(&mut self) -> bool {
        if !self.translate_to_chinese {
            return false;
        }
        self.translate_to_chinese = false;
        self.bilingual = false;
        true
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Output {
    Srt,
    Soft,
    #[serde(rename = "softMp4")]
    SoftMp4,
    Hard,
    Txt,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum State {
    Running,
    Finished,
    Failed { error: String },
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct SourceStamp {
    bytes: u64,
    modified: Duration,
}

impl SourceStamp {
    pub(crate) fn from_metadata(info: &Metadata) -> Option<Self> {
        Some(Self {
            bytes: info.len(),
            modified: info.modified().ok()?.duration_since(UNIX_EPOCH).ok()?,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Checkpoint {
    pub(crate) stamp: SourceStamp,
    pub(crate) files: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueuedTarget {
    pub(crate) id: String,
    pub(crate) expected: Option<Options>,
    pub(crate) was_cancelled: bool,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QueuedUpdate {
    pub(crate) updated: usize,
    pub(crate) unchanged: usize,
    pub(crate) ready_now: usize,
    pub(crate) skipped: Vec<QueuedSkip>,
}

#[derive(Debug, Serialize)]
pub(crate) struct QueuedSkip {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) reason: String,
}

pub(crate) fn start(queue: Queue, jobs: HistoryJobs, keys: KeyStore) {
    tauri::async_runtime::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            if jobs.shutting_down() {
                break;
            }
            let Some((id, options)) = queue.next_automatic_transcription() else {
                continue;
            };
            let Ok(job_id) = Uuid::parse_str(&id) else {
                continue;
            };
            let Ok((_reservation, cancel)) = jobs.reserve(job_id, true) else {
                continue;
            };
            match queue.claim_automatic_transcription(&id) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(error) => {
                    eprintln!("{error}");
                    continue;
                }
            }
            let result = transcribe(&queue, &id, options, keys.clone(), cancel).await;
            let state = match result {
                Ok(State::Cancelled) | Err(_) if jobs.shutting_down() => State::Interrupted,
                Ok(state) => state,
                Err(error) => State::Failed { error },
            };
            if let Err(error) = queue.finish_automatic_transcription(&id, state) {
                eprintln!("{error}");
            }
        }
    });
}

async fn transcribe(
    queue: &Queue,
    id: &str,
    options: Options,
    keys: KeyStore,
    cancel: watch::Receiver<bool>,
) -> Result<State, String> {
    if *cancel.borrow() {
        return Ok(State::Cancelled);
    }
    let source_queue = queue.clone();
    let source_id = id.to_owned();
    let (sources, warnings, completed) = tokio::task::spawn_blocking(move || {
        let task = source_queue.finished_task(&source_id)?;
        let saved = crate::output_inventory::available_transcription_checkpoints(&task);
        let discovery = batch_media::discover(&source_queue, vec![source_id])?;
        let total = discovery.files.len();
        let remaining: Vec<_> = discovery
            .files
            .into_iter()
            .map(|file| file.source)
            .filter(|source| !saved.contains(source.name()))
            .collect();
        let completed = total - remaining.len();
        Ok::<_, String>((remaining, discovery.warnings, completed))
    })
    .await
    .map_err(|_| "无法读取已下载的成品。")??;
    if *cancel.borrow() {
        return Ok(State::Cancelled);
    }
    if sources.is_empty() {
        if let Some(error) = warnings.into_iter().next() {
            return Err(error);
        }
        return if completed > 0 {
            Ok(State::Finished)
        } else {
            Err("找不到可转写的成品。".into())
        };
    }
    let settings = queue.settings().transcription;
    if !settings.is_configured() {
        return Err("请先启用语音转写，再从原任务发起转写。".into());
    }
    settings.validate()?;
    let translator = if options.translate_to_chinese {
        let key = tokio::task::spawn_blocking(move || keys.read())
            .await
            .map_err(|_| "无法读取 DeepSeek 配置。")??
            .ok_or("请先配置 DeepSeek API 密钥，再从原任务发起简体中文转写。")?;
        Some(Translator::new(key)?.with_bilingual(options.bilingual))
    } else {
        None
    };
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let video = match options.output {
        Output::Soft => Some(batch_transcription::VideoMode::Soft),
        Output::SoftMp4 => Some(batch_transcription::VideoMode::SoftMp4),
        Output::Hard => Some(batch_transcription::VideoMode::Hard),
        _ => None,
    };
    let output = OutputOptions {
        format: if options.output == Output::Txt {
            transcription::Format::Txt
        } else {
            transcription::Format::Srt
        },
        include_transcript: false,
    };
    let receipt = batch_transcription::export(
        queue,
        sources,
        batch_transcription::ExportOptions {
            destination: None,
            automatic_completed: Some(completed),
            manual_job: None,
            settings: &settings,
            output,
            video,
            translator: translator.as_ref(),
            audio_stream: None,
            ffmpeg,
            ffprobe,
            local: &HashMap::new(),
        },
        cancel,
        |progress| queue.update_automatic_transcription_progress(id, progress),
    )
    .await?;
    let state = receipt.automatic_result();
    if matches!(state, State::Finished) {
        if let Some(error) = warnings.into_iter().next() {
            return Ok(State::Failed { error });
        }
    }
    Ok(state)
}

#[tauri::command]
pub(crate) async fn set_queued_transcription(
    queue: tauri::State<'_, Queue>,
    keys: tauri::State<'_, KeyStore>,
    targets: Vec<QueuedTarget>,
    options: Option<Options>,
) -> Result<QueuedUpdate, String> {
    let queue = queue.inner().clone();
    let keys = keys.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(options) = options {
            let settings = queue.settings().transcription;
            if !settings.is_configured() {
                return Err("请先启用语音转写。".into());
            }
            settings.validate()?;
            if options.translate_to_chinese && keys.read()?.is_none() {
                return Err("请先配置 DeepSeek 密钥，或保留原声语言。".into());
            }
        }
        queue.set_queued_transcription(targets, options)
    })
    .await
    .map_err(|_| "保存转写设置中断。")?
}

#[tauri::command]
pub(crate) fn resume_automatic_transcription(
    queue: tauri::State<'_, Queue>,
    id: String,
    original_language: Option<bool>,
) -> Result<(), String> {
    queue.resume_automatic_transcription(&id, original_language.unwrap_or_default())
}

#[tauri::command]
pub(crate) fn cancel_automatic_transcription(
    queue: tauri::State<'_, Queue>,
    jobs: tauri::State<'_, HistoryJobs>,
    id: String,
) -> Result<(), String> {
    let uuid = Uuid::parse_str(&id).map_err(|_| "找不到所选转写任务。")?;
    if queue.cancel_automatic_transcription(&id)? {
        jobs.cancel(uuid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Tools,
        model::{DownloadOptions, Settings, Status},
    };
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    #[test]
    #[ignore = "requires bundled media tools, a Whisper model and a local speech video served over HTTP"]
    fn downloaded_speech_is_transcribed_in_the_background_and_remains_linked_to_its_original() {
        verify_download_transcription(false);
    }

    #[test]
    #[ignore = "requires bundled media tools, a Whisper model and a local speech video served over HTTP"]
    fn enabling_transcription_during_a_download_preserves_its_partial_and_uses_the_finished_original(
    ) {
        verify_download_transcription(true);
    }

    fn verify_download_transcription(configure_after_start: bool) {
        tauri::async_runtime::block_on(async {
            let work = tempfile::tempdir().unwrap();
            let resources = std::env::var_os("QD_TEST_RESOURCES").unwrap();
            let media_url = std::env::var("QD_AUTOMATIC_TRANSCRIPTION_URL").unwrap();
            let tools = Tools::discover(Path::new(&resources), work.path().join("cache"));
            let settings = Settings {
                destination: work.path().join("downloads").to_string_lossy().into_owned(),
                concurrency: 2,
                folder_by: Default::default(),
                connection: crate::connection::Connection {
                    direct: true,
                    speed_limit_kib: configure_after_start.then_some(100),
                    ..Default::default()
                },
                transcription: transcription::TranscriptionSettings {
                    executable: Some(std::env::var("QD_WHISPER_TEST_CLI").unwrap()),
                    model: Some(std::env::var("QD_WHISPER_TEST_MODEL").unwrap()),
                    language: transcription::Language::En,
                    use_bundled: None,
                },
            };
            let database = work.path().join("queue.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            let items = tools
                .analyze(vec![media_url], &settings.connection)
                .await
                .unwrap()
                .items;
            assert_eq!(items.len(), 1);
            let already_running = HistoryJobs::default();
            let manual = already_running.reserve(Uuid::new_v4(), true).unwrap();
            start(
                queue.clone(),
                already_running.clone(),
                KeyStore::new(work.path()),
            );
            let automatic = Options {
                output: Output::Soft,
                translate_to_chinese: false,
                bilingual: false,
            };
            queue
                .enqueue(
                    items,
                    DownloadOptions {
                        after_download_transcription: (!configure_after_start).then_some(automatic),
                        ..Default::default()
                    },
                )
                .unwrap();
            if configure_after_start {
                let id = queue.snapshot().tasks[0].id.clone();
                let partial = tokio::time::timeout(Duration::from_secs(20), async {
                    loop {
                        let task = queue.snapshot().tasks.remove(0);
                        assert!(
                            !matches!(task.status, Status::Done | Status::Failed),
                            "{:?}",
                            task.error
                        );
                        if let Some(path) = fs::read_dir(crate::engine::staging_dir(&task))
                            .into_iter()
                            .flatten()
                            .filter_map(Result::ok)
                            .map(|entry| entry.path())
                            .find(|path| {
                                path.extension().is_some_and(|ext| ext == "part")
                                    && path.metadata().is_ok_and(|info| info.len() > 16_384)
                            })
                        {
                            break path;
                        }
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                })
                .await
                .unwrap();
                let existing = fs::read(&partial).unwrap();
                let receipt = queue
                    .set_queued_transcription(
                        vec![QueuedTarget {
                            id: id.clone(),
                            expected: None,
                            was_cancelled: false,
                        }],
                        Some(automatic),
                    )
                    .unwrap();
                assert_eq!((receipt.updated, receipt.ready_now), (1, 0));
                let updated = queue.snapshot().tasks.remove(0);
                assert_eq!(updated.id, id);
                assert_eq!(updated.status, Status::Downloading);
                assert!(fs::read(&partial).unwrap().starts_with(&existing));
            }
            let original = tokio::time::timeout(Duration::from_secs(40), async {
                loop {
                    let task = queue.snapshot().tasks.remove(0);
                    assert_ne!(task.status, Status::Failed, "{:?}", task.error);
                    if task.status == Status::Done {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert!(original.automatic_transcription.is_none());
            let original_path = PathBuf::from(original.output_path.as_ref().unwrap());
            let bytes = fs::read(&original_path).unwrap();
            drop(manual);
            let completed = tokio::time::timeout(Duration::from_secs(60), async {
                loop {
                    let task = queue.snapshot().tasks.remove(0);
                    if let Some(State::Failed { error }) = &task.automatic_transcription {
                        panic!("{error}");
                    }
                    if matches!(task.automatic_transcription, Some(State::Finished)) {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            already_running.begin_shutdown();
            assert_eq!(completed.status, Status::Done);
            assert_eq!(completed.id, original.id);
            assert_eq!(completed.transcription_files.len(), 1);
            let version = original_path
                .parent()
                .unwrap()
                .join(&completed.transcription_files[0]);
            assert_eq!(version.extension().unwrap(), "mkv");
            let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
            let spec = crate::history_merge::inspect_output(&version, ffprobe)
                .await
                .unwrap();
            assert!(spec.tracks.iter().any(|track| track.kind == "subtitle"));
            assert_eq!(fs::read(&original_path).unwrap(), bytes);
            let reopened = Queue::open(&database, settings, tools).unwrap().snapshot();
            assert!(matches!(
                reopened.tasks[0].automatic_transcription,
                Some(State::Finished)
            ));
            assert_eq!(
                reopened.tasks[0].transcription_files,
                completed.transcription_files
            );
        });
    }
}
