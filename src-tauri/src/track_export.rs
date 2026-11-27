use crate::{engine::safe_component, history_merge::OutputTrack};
use serde::Serialize;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const MAX_TRACKS: usize = 32;

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub directory: String,
    pub files: Vec<String>,
}

pub(crate) fn select<'a>(
    tracks: &'a [OutputTrack],
    selected: &[usize],
    kind: &str,
    label: &str,
) -> Result<Vec<&'a OutputTrack>, String> {
    let mut seen = HashSet::new();
    if !(1..=MAX_TRACKS).contains(&selected.len())
        || selected.iter().any(|index| !seen.insert(index))
    {
        return Err(format!("请选择 1 到 {MAX_TRACKS} 条不同的{label}。"));
    }
    selected
        .iter()
        .map(|&index| {
            tracks
                .iter()
                .find(|track| track.index == index && track.kind == kind)
                .ok_or_else(|| {
                    format!(
                        "第 {} 条轨道已变更，请重新核对成品。",
                        index.saturating_add(1)
                    )
                })
        })
        .collect()
}

pub(crate) fn file_name(track: &OutputTrack, label: &str, extension: &str) -> String {
    let number = track.index.saturating_add(1);
    let language = track
        .language
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .map(safe_component)
        .unwrap_or_else(|| "未标注语言".into());
    format!("{label} {number:02} - {language}.{extension}")
}

pub(crate) fn work_directory(
    source: &Path,
    destination: &Path,
    label: &str,
) -> Result<TempDir, String> {
    if !destination.is_absolute() || !destination.is_dir() {
        return Err(format!("请选择本机的{label}保存目录。"));
    }
    let stem = source
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("成品");
    tempfile::Builder::new()
        .prefix(&format!("{} {label}-", safe_component(stem)))
        .tempdir_in(destination)
        .map_err(|_| format!("无法在所选位置创建{label}文件夹。"))
}

pub(crate) fn publish<'a>(
    work: TempDir,
    names: impl IntoIterator<Item = &'a str>,
    cancelled: bool,
    label: &str,
) -> Result<PathBuf, String> {
    if cancelled {
        return Err(format!("已取消{label}导出。"));
    }
    if names.into_iter().any(|name| {
        !fs::metadata(work.path().join(name)).is_ok_and(|info| info.is_file() && info.len() > 0)
    }) {
        return Err(format!("至少一条{label}没有可导出的内容。"));
    }
    Ok(work.keep())
}
