use crate::{
    batch_media::{self, Discovery, Progress, Source},
    engine::{safe_component, INPUT_LIMIT},
    history_merge::tag_copy::{self, Container},
    media_tags::MediaTags,
    model::validate_selected_directory,
    output_inventory,
    queue::Queue,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use tokio::sync::watch;
use uuid::Uuid;

pub(crate) const FOLDER_PREFIX: &str = "标签副本-";

pub(crate) fn discover(queue: &Queue, ids: Vec<String>) -> Result<Discovery, String> {
    batch_media::discover_from(queue, ids, |task| {
        output_inventory::playlist_media(task)
            .map(|(files, missing)| (files.into_iter().map(|file| file.name).collect(), missing))
    })
    .map(filter_supported)
}

pub(crate) fn filter_supported(mut discovery: Discovery) -> Discovery {
    discovery.files.retain(|file| {
        let name = file.source.name();
        if Container::for_path(Path::new(name)).is_some() {
            true
        } else {
            discovery
                .warnings
                .push(format!("「{name}」的容器暂不支持编辑标签。"));
            false
        }
    });
    discovery
}

#[derive(Deserialize)]
pub(crate) struct Position {
    number: usize,
    track: Option<u16>,
}

pub(crate) fn validate(
    sources: &[Source],
    positions: &[Position],
    tags: &MediaTags,
) -> Result<(), String> {
    batch_media::validate_sources(sources)?;
    let mut seen = HashSet::new();
    if positions.len() != sources.len()
        || positions.iter().any(|position| {
            !(1..=INPUT_LIMIT).contains(&position.number) || !seen.insert(position.number)
        })
    {
        return Err("成品保存顺序无效，请重新选择文件。".into());
    }
    if positions.iter().any(|position| position.track == Some(0))
        || (tags.track.is_some() && positions.iter().any(|position| position.track.is_some()))
    {
        return Err("曲目编号无效，请重新设置。".into());
    }
    if tags.is_empty() {
        if positions.iter().any(|position| position.track.is_none()) {
            return Err("请至少修改一项标签。".into());
        }
        return Ok(());
    }
    tags.validate_edits(true)
}

#[derive(Serialize)]
struct Outcome {
    position: usize,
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
    pub(crate) resume: bool,
    pub(crate) tags: MediaTags,
    pub(crate) ffmpeg: &'a Path,
    pub(crate) ffprobe: &'a Path,
    pub(crate) local: &'a HashMap<Uuid, PathBuf>,
}

pub(crate) async fn export(
    queue: &Queue,
    sources: Vec<Source>,
    positions: Vec<Position>,
    options: ExportOptions<'_>,
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    validate(&sources, &positions, &options.tags)?;
    validate_selected_directory(options.destination)?;
    let mut scratch = if options.resume {
        if !fs::symlink_metadata(options.destination).is_ok_and(|metadata| metadata.is_dir()) {
            return Err("原标签副本文件夹已不可用。".into());
        }
        None
    } else {
        Some(
            tempfile::Builder::new()
                .prefix(FOLDER_PREFIX)
                .tempdir_in(options.destination)
                .map_err(|error| format!("无法创建标签副本文件夹。{error}"))?,
        )
    };
    let directory = scratch
        .as_ref()
        .map_or(options.destination, tempfile::TempDir::path)
        .to_owned();
    let total = sources.len();
    let mut results = Vec::with_capacity(total);
    for (source, position) in sources.into_iter().zip(positions) {
        if *cancel.borrow() {
            break;
        }
        progress(Progress {
            finished: results.len(),
            total,
            current: source.name().into(),
        });
        if *cancel.borrow() {
            break;
        }
        let result = match batch_media::resolve(queue, &source, options.local) {
            Ok(path) => save_file(&path, &position, &directory, &options, &mut cancel).await,
            Err(error) => Err(error),
        };
        let (output, error) = match result {
            Ok(name) => {
                if let Some(work) = scratch.take() {
                    let _ = work.keep();
                }
                (Some(name), None)
            }
            Err(_) if *cancel.borrow() => break,
            Err(error) => (None, Some(error)),
        };
        results.push(Outcome {
            position: position.number,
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

async fn save_file(
    source: &Path,
    position: &Position,
    directory: &Path,
    options: &ExportOptions<'_>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<String, String> {
    let container = Container::for_path(source).ok_or("这个音视频容器不支持另存标签副本。")?;
    let extension = &container.extension;
    let stem = source
        .file_stem()
        .and_then(|name| name.to_str())
        .map_or_else(|| "成品".into(), safe_component);
    let name = format!("{:03} - {stem}.{extension}", position.number);
    let mut tags = options.tags.clone();
    if let Some(track) = position.track {
        tags.track = Some(track.to_string());
    }
    tag_copy::export(
        source,
        &directory.join(&name),
        container,
        tags,
        options.ffmpeg,
        options.ffprobe,
        cancel,
    )
    .await?;
    Ok(name)
}
