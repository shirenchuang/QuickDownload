use super::{history_subtitle, TranslateError, Translator};
use crate::{
    automatic_transcription::SourceStamp,
    batch_media::{self, Source},
    batch_transcription::{ManualJob, Outcome, Progress, Receipt, Stage},
    history_merge,
    output_inventory::{self, ReviewKind},
    queue::Queue,
    subtitle_export,
    transcription::output_name,
};
use std::path::{Path, PathBuf};
use tokio::sync::watch;

pub(crate) fn validate_sources(sources: &[Source]) -> Result<(), String> {
    if sources
        .iter()
        .any(|source| !matches!(source, Source::History { .. }))
    {
        return Err("请从历史成品选择原字幕。".into());
    }
    batch_media::validate_sources(sources)
}

pub(crate) async fn export(
    queue: &Queue,
    sources: Vec<Source>,
    skip_existing: bool,
    embedded_track: Option<usize>,
    manual_job: Option<ManualJob>,
    translator: &Translator,
    mut cancel: watch::Receiver<bool>,
    update: impl Fn(Progress) + Sync,
) -> Receipt {
    let completed = manual_job.map_or(0, |job| job.completed);
    let total = completed + sources.len();
    let mut results = Vec::with_capacity(total);
    let mut files = Vec::new();
    for source in sources {
        if *cancel.borrow() {
            break;
        }
        let finished = completed + results.len();
        let report = |stage, percent| {
            update(Progress {
                finished,
                total,
                current: source.name().to_owned(),
                source: source.clone(),
                stage,
                percent,
            });
        };
        report(Stage::Inspect, None);
        let result = translate_one(
            queue,
            &source,
            skip_existing,
            embedded_track,
            manual_job.map(|job| job.id),
            translator,
            &mut cancel,
            &report,
        )
        .await;
        let (output, output_index, error, stop) = match result {
            Ok(path) => {
                let output = output_name(&path);
                let index = files.len();
                files.push(path);
                (Some(output), Some(index), None, false)
            }
            Err(_) if *cancel.borrow() => break,
            Err(error) => {
                let stop = matches!(error, TranslateError::Service(_));
                (None, None, Some(error.into()), stop)
            }
        };
        results.push(Outcome {
            source,
            output,
            output_index,
            transcript: None,
            transcript_index: None,
            error,
        });
        if stop {
            break;
        }
    }
    Receipt {
        directory: None,
        files,
        results,
        cancelled: *cancel.borrow(),
    }
}

async fn translate_one(
    queue: &Queue,
    source: &Source,
    skip_existing: bool,
    embedded_track: Option<usize>,
    manual_job: Option<uuid::Uuid>,
    translator: &Translator,
    cancel: &mut watch::Receiver<bool>,
    report: &(dyn Fn(Stage, Option<u8>) + Sync),
) -> Result<PathBuf, TranslateError> {
    crate::history_merge::check_cancel(cancel).map_err(TranslateError::File)?;
    let Source::History { task_id, name } = source else {
        return Err(TranslateError::File("请从历史成品选择原字幕。".into()));
    };
    let task = queue.finished_task(task_id).map_err(TranslateError::File)?;
    let (path, kind) = output_inventory::review_file(&task, name).map_err(TranslateError::File)?;
    let expected = if embedded_track.is_some() {
        ReviewKind::Media
    } else {
        ReviewKind::Subtitle
    };
    if kind != expected || task.subtitle_translations.contains_key(name) {
        return Err(TranslateError::File("请选择成品清单中的原字幕。".into()));
    }
    if skip_existing {
        if let Some(output) = output_inventory::available_subtitle_translation(
            &task,
            name,
            translator.is_bilingual(),
            embedded_track,
        ) {
            if let Some(id) = manual_job {
                queue
                    .checkpoint_manual_transcription_file(id, source, &[&output])
                    .map_err(TranslateError::File)?;
            }
            return Ok(output);
        }
    }
    let (srt, stamp) = if let Some(index) = embedded_track {
        report(Stage::ExtractSubtitle, None);
        embedded_subtitle(queue, &path, index, cancel).await
    } else {
        history_subtitle(&path).await
    }
    .map_err(TranslateError::File)?;
    report(Stage::Translate, Some(0));
    let translation = translator
        .translate_srt(&srt, cancel, |percent| {
            report(Stage::Translate, Some(percent));
        })
        .await?;
    report(Stage::Save, None);
    let queue = queue.clone();
    let (task_id, name) = (task_id.clone(), name.clone());
    let bilingual = translator.is_bilingual();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        crate::history_merge::check_cancel(&cancel)?;
        queue.save_subtitle_translation(
            &task_id,
            &name,
            &path,
            stamp,
            &translation,
            bilingual,
            embedded_track,
            manual_job,
        )
    })
    .await
    .map_err(|_| TranslateError::File("无法保存中文译文。".into()))?
    .map_err(TranslateError::File)
}

async fn embedded_subtitle(
    queue: &Queue,
    source: &Path,
    index: usize,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(String, SourceStamp), String> {
    let source_stamp = || async {
        tokio::fs::symlink_metadata(source)
            .await
            .ok()
            .filter(|info| info.is_file())
            .and_then(|info| SourceStamp::from_metadata(&info))
    };
    let stamp = source_stamp().await.ok_or("无法核对原视频。")?;
    let tools = queue.tools.refreshed();
    let (ffmpeg, ffprobe) = tools.ffmpeg_tools()?;
    let media = history_merge::inspect_output_cancellable(source, ffprobe, cancel).await?;
    let outputs = subtitle_export::plan(&media.tracks, &[index], subtitle_export::Format::Srt)
        .map_err(|_| "请选择可转换为文字的字幕轨。")?;
    let scratch = tempfile::tempdir().map_err(|_| "无法创建字幕暂存目录。")?;
    history_merge::write_subtitle_tracks(source, scratch.path(), &outputs, ffmpeg, cancel).await?;
    if source_stamp().await != Some(stamp) {
        return Err("原视频已移动或变更，请刷新成品详情。".into());
    }
    let (srt, _) = history_subtitle(&scratch.path().join(&outputs[0].name)).await?;
    Ok((srt, stamp))
}
