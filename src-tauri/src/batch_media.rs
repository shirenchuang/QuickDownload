use crate::{
    engine::INPUT_LIMIT,
    history_merge::OutputTrack,
    model::Task,
    output_inventory::{self, ReviewKind},
    queue::Queue,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
pub(crate) enum Source {
    History { task_id: String, name: String },
    Local { local_id: Uuid, name: String },
}

impl Source {
    pub(crate) fn name(&self) -> &str {
        match self {
            Self::History { name, .. } | Self::Local { name, .. } => name,
        }
    }
}

pub(crate) const LOCAL_EXTENSIONS: &[&str] = &[
    "3gp", "aac", "ac3", "aif", "aiff", "asf", "avi", "flac", "flv", "m2ts", "m4a", "m4b", "m4v",
    "mka", "mkv", "mov", "mp3", "mp4", "mpeg", "mpg", "mts", "mxf", "oga", "ogg", "opus", "ts",
    "wav", "webm", "wma", "wmv",
];

#[derive(Serialize)]
pub(crate) struct Candidate {
    #[serde(flatten)]
    pub(crate) source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Discovery {
    pub(crate) files: Vec<Candidate>,
    pub(crate) warnings: Vec<String>,
    limit: usize,
}

pub(crate) fn discover(queue: &Queue, ids: Vec<String>) -> Result<Discovery, String> {
    discover_from(queue, ids, output_inventory::primary_av_files)
}

pub(crate) fn discover_from(
    queue: &Queue,
    ids: Vec<String>,
    media: impl Fn(&Task) -> Result<(Vec<String>, bool), String>,
) -> Result<Discovery, String> {
    discover_named(queue, ids, media, "可用的音视频主成品")
}

pub(crate) fn discover_subtitles(
    queue: &Queue,
    ids: Vec<String>,
    bilingual: bool,
) -> Result<Discovery, String> {
    discover_named(
        queue,
        ids,
        |task| output_inventory::untranslated_subtitles(task, bilingual).map(|names| (names, false)),
        "可翻译的未处理字幕",
    )
}

fn discover_named(
    queue: &Queue,
    ids: Vec<String>,
    media: impl Fn(&Task) -> Result<(Vec<String>, bool), String>,
    empty: &str,
) -> Result<Discovery, String> {
    if !(1..=INPUT_LIMIT).contains(&ids.len()) {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个历史任务。"));
    }
    let mut selected = HashSet::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for id in ids {
        if !selected.insert(id.clone()) {
            continue;
        }
        let Ok(task) = queue.finished_task(&id) else {
            warnings.push("有一项历史任务已不可用。".into());
            continue;
        };
        match media(&task) {
            Ok((names, _)) if names.is_empty() => {
                warnings.push(format!("「{}」没有{empty}。", task.item.title));
            }
            Ok((names, missing)) => {
                if missing {
                    warnings.push(format!("「{}」的部分主成品已不可用。", task.item.title));
                }
                files.extend(names.into_iter().map(|name| Candidate {
                    source: Source::History {
                        task_id: id.clone(),
                        name,
                    },
                    title: Some(task.item.title.clone()),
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

pub(crate) fn discover_local(
    paths: Vec<PathBuf>,
) -> Result<(Discovery, HashMap<Uuid, PathBuf>), String> {
    if paths.len() > INPUT_LIMIT {
        return Err(format!("每次最多选择 {INPUT_LIMIT} 个媒体文件。"));
    }
    let mut selected = HashSet::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    let mut local = HashMap::new();
    for path in paths {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let extension = path.extension().and_then(|ext| ext.to_str());
        if !path.is_absolute()
            || !extension.is_some_and(|ext| {
                LOCAL_EXTENSIONS
                    .iter()
                    .any(|allowed| ext.eq_ignore_ascii_case(allowed))
            })
        {
            warnings.push(format!("「{name}」的文件格式暂不支持。"));
            continue;
        }
        let canonical = path.canonicalize().ok().filter(|path| {
            fs::symlink_metadata(path)
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() > 0)
        });
        let Some(canonical) = canonical else {
            warnings.push(format!("无法读取「{name}」。"));
            continue;
        };
        if selected.insert(canonical.clone()) {
            let local_id = Uuid::new_v4();
            local.insert(local_id, canonical);
            files.push(Candidate {
                source: Source::Local { local_id, name },
                title: path
                    .parent()
                    .and_then(Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned()),
            });
        }
    }
    Ok((
        Discovery {
            files,
            warnings,
            limit: INPUT_LIMIT,
        },
        local,
    ))
}

#[derive(Serialize)]
pub(crate) struct Progress {
    pub(crate) finished: usize,
    pub(crate) total: usize,
    pub(crate) current: String,
}

pub(crate) fn validate_sources(sources: &[Source]) -> Result<(), String> {
    let mut history = HashSet::new();
    let mut local = HashSet::new();
    if !(1..=INPUT_LIMIT).contains(&sources.len())
        || sources.iter().any(|source| match source {
            Source::History { task_id, name } => !history.insert((task_id, name)),
            Source::Local { local_id, .. } => !local.insert(local_id),
        })
    {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个不同的媒体文件。"));
    }
    Ok(())
}

pub(crate) fn resolve(
    queue: &Queue,
    source: &Source,
    local: &HashMap<Uuid, PathBuf>,
) -> Result<PathBuf, String> {
    match source {
        Source::History { task_id, name } => {
            let task = queue.finished_task(task_id)?;
            let (path, kind) = output_inventory::review_file(&task, name)?;
            if kind != ReviewKind::Media {
                return Err("请选择音频或视频成品。".into());
            }
            Ok(path)
        }
        Source::Local { local_id, .. } => local
            .get(local_id)
            .filter(|path| {
                fs::symlink_metadata(path).is_ok_and(|info| info.is_file() && info.len() > 0)
            })
            .cloned()
            .ok_or_else(|| "所选文件已移动或无法读取，请重新选择。".into()),
    }
}

pub(crate) fn default_audio(tracks: &[OutputTrack]) -> Option<&OutputTrack> {
    let mut audio = tracks.iter().filter(|track| track.kind == "audio");
    audio
        .clone()
        .find(|track| track.default)
        .or_else(|| audio.next())
}
