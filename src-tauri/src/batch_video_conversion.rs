use crate::{
    batch_media::Progress,
    editing_video::{self, ExportFormat},
    engine::{safe_component, INPUT_LIMIT},
    model::validate_selected_directory,
    output_inventory,
    queue::Queue,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};
use tokio::sync::watch;

#[derive(Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VideoSource {
    pub(crate) task_id: String,
    pub(crate) name: String,
}

#[derive(Serialize)]
struct Candidate {
    #[serde(flatten)]
    source: VideoSource,
    title: String,
}

#[derive(Serialize)]
pub(crate) struct Discovery {
    files: Vec<Candidate>,
    warnings: Vec<String>,
    limit: usize,
}

pub(crate) fn discover(queue: &Queue, ids: Vec<String>) -> Result<Discovery, String> {
    if !(1..=INPUT_LIMIT).contains(&ids.len()) {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个历史任务。"));
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for id in ids.into_iter().filter(|id| seen.insert(id.clone())) {
        let Ok(task) = queue.finished_task(&id) else {
            warnings.push("有一项历史任务已不可用。".into());
            continue;
        };
        match output_inventory::history_video_files(&task) {
            Ok((names, _)) if names.is_empty() => {
                warnings.push(format!("「{}」没有可用的视频成品。", task.item.title));
            }
            Ok((names, missing)) => {
                if missing {
                    warnings.push(format!("「{}」的部分成品已不可用。", task.item.title));
                }
                files.extend(names.into_iter().map(|name| Candidate {
                    source: VideoSource {
                        task_id: id.clone(),
                        name,
                    },
                    title: task.item.title.clone(),
                }));
            }
            Err(error) => warnings.push(format!("「{}」{error}", task.item.title)),
        }
    }
    Ok(Discovery {
        files,
        warnings,
        limit: INPUT_LIMIT,
    })
}

pub(crate) fn validate(sources: &[VideoSource]) -> Result<(), String> {
    let mut seen = HashSet::new();
    if !(1..=INPUT_LIMIT).contains(&sources.len()) || sources.iter().any(|item| !seen.insert(item))
    {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个不同的视频文件。"));
    }
    Ok(())
}

#[derive(Serialize)]
struct Outcome {
    #[serde(flatten)]
    source: VideoSource,
    output: Option<String>,
    error: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) directory: Option<String>,
    results: Vec<Outcome>,
    cancelled: bool,
}

pub(crate) struct ExportOptions<'a> {
    pub(crate) destination: &'a Path,
    pub(crate) format: ExportFormat,
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
}

pub(crate) async fn export(
    queue: &Queue,
    sources: Vec<VideoSource>,
    options: ExportOptions<'_>,
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    validate_selected_directory(options.destination)?;
    let work = tempfile::Builder::new()
        .prefix("批量转换-")
        .tempdir_in(options.destination)
        .map_err(|error| format!("无法创建批量转换文件夹。{error}"))?;
    let mut scratch = Some(work);
    let directory = scratch.as_ref().unwrap().path().to_path_buf();
    let total = sources.len();
    let mut results = Vec::with_capacity(total);
    let mut converted_sources = HashSet::new();
    for (index, source) in sources.into_iter().enumerate() {
        if *cancel.borrow() {
            break;
        }
        progress(Progress {
            finished: results.len(),
            total,
            current: source.name.clone(),
        });
        let input = queue
            .finished_task(&source.task_id)
            .and_then(|task| output_inventory::video_file(&task, &source.name))
            .and_then(|path| {
                path.canonicalize()
                    .map_err(|_| "无法读取选中的视频文件。".into())
            });
        let (output, error) = match input {
            Ok(path) if !converted_sources.contains(&path) => {
                let stem = path
                    .file_stem()
                    .and_then(|name| name.to_str())
                    .map(safe_component)
                    .unwrap_or_else(|| "成品".into());
                let name = format!("{:03} - {stem}.{}", index + 1, options.format.extension());
                match editing_video::export(
                    &path,
                    &directory.join(&name),
                    options.format,
                    options.ffmpeg,
                    options.ffprobe,
                    &mut cancel,
                )
                .await
                {
                    Ok(()) => {
                        converted_sources.insert(path);
                        if let Some(work) = scratch.take() {
                            let _ = work.keep();
                        }
                        (Some(name), None)
                    }
                    Err(_) if *cancel.borrow() => break,
                    Err(error) => (None, Some(error)),
                }
            }
            Ok(_) => (None, Some("同一个视频文件已在本批转换。".into())),
            Err(error) => (None, Some(error)),
        };
        results.push(Outcome {
            source,
            output,
            error,
        });
    }
    Ok(Receipt {
        directory: scratch
            .is_none()
            .then(|| directory.to_string_lossy().into_owned()),
        results,
        cancelled: *cancel.borrow(),
    })
}
