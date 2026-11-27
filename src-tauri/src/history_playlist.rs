use crate::{engine::INPUT_LIMIT, output_inventory, queue::Queue};
use serde::{Deserialize, Serialize};
use std::{
    collections::{hash_map::Entry, HashMap, HashSet},
    fmt::Write as _,
    io::Write as _,
    path::{Component, Path, PathBuf},
};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Selection {
    task_id: String,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    #[serde(flatten)]
    selection: Selection,
    title: String,
    video: bool,
    selected_by_default: bool,
}

#[derive(Serialize)]
pub(crate) struct Preview {
    files: Vec<Candidate>,
    warnings: Vec<String>,
    limit: usize,
}

pub(crate) fn preview(queue: &Queue, ids: Vec<String>) -> Result<Preview, String> {
    if !(1..=INPUT_LIMIT).contains(&ids.len()) {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个历史任务。"));
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Ok(task) = queue.finished_task(&id) else {
            warnings.push("有一项历史任务已不可用。".into());
            continue;
        };
        let title = &task.item.title;
        match output_inventory::playlist_media(&task) {
            Ok((media, _)) if media.is_empty() => {
                warnings.push(format!("「{title}」没有可播放的成品。"));
            }
            Ok((media, missing)) => {
                if missing {
                    warnings.push(format!("「{title}」的部分成品已不可用。"));
                }
                let has_video = media.iter().any(|file| file.video);
                files.extend(media.into_iter().map(|file| Candidate {
                    selection: Selection {
                        task_id: id.clone(),
                        name: file.name,
                    },
                    title: title.clone(),
                    video: file.video,
                    selected_by_default: file.video || !has_video,
                }));
            }
            Err(error) => warnings.push(format!("「{title}」{error}")),
        }
    }
    Ok(Preview {
        files,
        warnings,
        limit: INPUT_LIMIT,
    })
}

pub(crate) fn validate(files: &[Selection]) -> Result<(), String> {
    if !(1..=INPUT_LIMIT).contains(&files.len()) {
        return Err(format!("请选择 1 到 {INPUT_LIMIT} 个成品文件。"));
    }
    let mut seen = HashSet::new();
    if files
        .iter()
        .any(|item| !seen.insert((&item.task_id, &item.name)))
    {
        return Err("播放清单中有重复成品。".into());
    }
    Ok(())
}

pub(crate) fn export(
    queue: &Queue,
    files: &[Selection],
    destination: &Path,
    relative: bool,
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut media_by_task = HashMap::new();
    let mut items = Vec::with_capacity(files.len());
    let mut seen_paths = HashSet::new();
    for item in files {
        let (task, names) = match media_by_task.entry(&item.task_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let task = queue.finished_task(&item.task_id)?;
                let (files, _) = output_inventory::playlist_media(&task)?;
                let names = files
                    .into_iter()
                    .map(|file| file.name)
                    .collect::<HashSet<_>>();
                entry.insert((task, names))
            }
        };
        if !names.contains(&item.name) {
            return Err(format!("「{}」已不可播放，请重新核对成品。", item.name));
        }
        let path = output_inventory::file(task, &item.name)?;
        let canonical = path
            .canonicalize()
            .map_err(|_| "成品已移动或无法访问，请重新核对。")?;
        if !seen_paths.insert(canonical.clone()) {
            return Err(format!(
                "「{}」与清单中的另一项指向同一文件，请保留其中一项。",
                item.name
            ));
        }
        let title = if names.len() == 1 {
            &task.item.title
        } else {
            &item.name
        };
        items.push((path, canonical, title.clone()));
    }
    let parent = destination.parent().ok_or("无法确定播放清单的保存位置。")?;
    let relative_to = if relative {
        Some(
            parent
                .canonicalize()
                .map_err(|_| "无法访问播放清单所在文件夹。")?,
        )
    } else {
        None
    };
    let list = render(&items, relative_to.as_deref())?;
    let mut draft = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("无法创建播放清单。{error}"))?;
    draft
        .write_all(list.as_bytes())
        .and_then(|()| draft.as_file().sync_all())
        .map_err(|error| format!("无法写入播放清单。{error}"))?;
    if *cancel.borrow() {
        return Err("已取消导出播放清单。".into());
    }
    draft
        .persist_noclobber(destination)
        .map_err(|error| format!("无法保存播放清单。{}", error.error))?;
    Ok(())
}

fn render(
    items: &[(PathBuf, PathBuf, String)],
    relative_to: Option<&Path>,
) -> Result<String, String> {
    let mut list = String::from("#EXTM3U\n");
    for (path, canonical, title) in items {
        let location = if let Some(directory) = relative_to {
            relative_location(canonical, directory)
                .map_err(|error| format!("「{title}」{error}"))?
        } else {
            url::Url::from_file_path(path)
                .map_err(|_| format!("无法读取「{title}」的成品路径。"))?
                .to_string()
        };
        let title: String = title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        writeln!(list, "#EXTINF:-1,{}\n{location}", title.trim()).expect("writing to a String");
    }
    Ok(list)
}

fn relative_location(path: &Path, directory: &Path) -> Result<String, &'static str> {
    const INVALID_PATH: &str = "的路径含播放器可能误读的字符。请改用完整路径。";
    let relative = path
        .strip_prefix(directory)
        .map_err(|_| "不在清单文件夹内。请把清单保存到成品的共同上级文件夹，或改用完整路径。")?;
    let mut result = String::from("./");
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(INVALID_PATH);
        };
        let name = name.to_str().ok_or(INVALID_PATH)?;
        // Some players resolve relative entries as URI references and others as filesystem paths.
        if name.contains(['\\', ':', '#', '?', '%'])
            || name.chars().any(char::is_control)
            || name.trim_end() != name
        {
            return Err(INVALID_PATH);
        }
        if result.len() > 2 {
            result.push('/');
        }
        result.push_str(name);
    }
    Ok(result)
}
