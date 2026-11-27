use crate::{
    model::{Status, Task},
    output_inventory::{managed_directory, needs_relink},
    queue::Queue,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use tauri::{State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

const TASK_LIMIT: usize = 500;
const ENTRY_LIMIT: usize = 25_000;
const SEARCH_DEPTH: usize = 4;

#[derive(Default)]
pub(crate) struct Pending(Mutex<Option<(Uuid, Vec<Change>)>>);

pub(crate) struct Change {
    pub id: String,
    pub old_path: String,
    pub new_path: String,
    pub directory: Option<String>,
    folder: PathBuf,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: String,
    title: String,
    old_path: String,
    new_path: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    token: Uuid,
    directory: String,
    rows: Vec<Row>,
    available: usize,
    unmatched: usize,
    ambiguous: usize,
    truncated: bool,
}

#[derive(Serialize)]
pub(crate) struct Receipt {
    updated: usize,
    skipped: usize,
}

fn folder_key(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_str()?.to_lowercase())
}

fn selected_directory(path: &Path) -> bool {
    path.is_absolute() && fs::symlink_metadata(path).is_ok_and(|data| data.is_dir())
}

fn candidate(task: &Task, folder: &Path) -> Option<Change> {
    let previous = task.output_path.as_deref()?;
    // Resolve only directories explicitly visited by the picker or its bounded search.
    if !selected_directory(folder) {
        return None;
    }
    let old_directory = managed_directory(task);
    let recorded = Path::new(previous);
    let (relative, managed) = match recorded.strip_prefix(&old_directory) {
        Ok(relative)
            if relative.components().count() <= 1
                && relative
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))) =>
        {
            (relative, true)
        }
        Ok(_) => return None,
        Err(_) => (Path::new(recorded.file_name()?), false),
    };
    // Older directory-only records without exact names need a matching task directory.
    if relative.as_os_str().is_empty()
        && task.media_files.is_empty()
        && task.audio_files.is_empty()
        && task.subtitle_files.is_empty()
        && task.folder_name.is_none()
        && folder_key(folder) != folder_key(&old_directory)
    {
        return None;
    }
    let new_path = if relative.as_os_str().is_empty() {
        folder.to_path_buf()
    } else {
        folder.join(relative)
    };
    let new_path = new_path.to_str()?.to_owned();
    if new_path == previous {
        return None;
    }
    let directory = if managed {
        Some(folder.to_str()?.to_owned())
    } else {
        None
    };
    let mut moved = task.clone();
    moved.output_path = Some(new_path.clone());
    moved.relocated_directory = directory.clone();
    if needs_relink(&moved) {
        return None;
    }
    Some(Change {
        id: task.id.clone(),
        old_path: previous.to_owned(),
        new_path,
        directory,
        folder: folder.to_path_buf(),
    })
}

fn index_directories(
    root: &Path,
    names: &HashSet<String>,
) -> (HashMap<String, Vec<PathBuf>>, bool) {
    let mut index = HashMap::<String, Vec<PathBuf>>::new();
    let mut remaining = ENTRY_LIMIT;
    let mut pending = VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((directory, level)) = pending.pop_front() {
        if let Some(key) = folder_key(&directory).filter(|key| names.contains(key)) {
            index.entry(key).or_default().push(directory.clone());
        }
        if level == SEARCH_DEPTH {
            continue;
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        #[cfg(windows)]
        let Ok(resolved_directory) = directory.canonicalize() else {
            continue;
        };
        for entry in entries {
            if remaining == 0 {
                return (index, true);
            }
            remaining -= 1;
            let Ok(entry) = entry else { continue };
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let child = entry.path();
            // Do not walk through junctions on Windows.
            #[cfg(windows)]
            if !child
                .canonicalize()
                .is_ok_and(|actual| actual == resolved_directory.join(entry.file_name()))
            {
                continue;
            }
            pending.push_back((child, level + 1));
        }
    }
    (index, false)
}

pub(crate) fn plan(
    tasks: Vec<Task>,
    root: &Path,
    single: bool,
) -> Result<(Preview, Vec<Change>), String> {
    if !selected_directory(root) {
        return Err("请选择可访问的成品文件夹。".into());
    }
    let mut result = Preview {
        token: Uuid::new_v4(),
        directory: root.to_string_lossy().into_owned(),
        rows: Vec::new(),
        available: 0,
        unmatched: 0,
        ambiguous: 0,
        truncated: false,
    };
    let mut missing = Vec::new();
    for task in tasks {
        if needs_relink(&task) {
            missing.push(task);
        } else {
            result.available += 1;
        }
    }
    let mut changes = Vec::new();
    let direct = single
        .then(|| missing.first().and_then(|task| candidate(task, root)))
        .flatten();
    let mut matched = Vec::new();
    if let Some(change) = direct {
        matched.push((&missing[0], change));
    } else {
        let names = missing
            .iter()
            .filter_map(|task| folder_key(&managed_directory(task)))
            .collect();
        let (index, truncated) = if missing.is_empty() {
            (HashMap::new(), false)
        } else {
            index_directories(root, &names)
        };
        result.truncated = truncated;
        for task in &missing {
            let key = folder_key(&managed_directory(task));
            let mut candidates = key
                .as_ref()
                .and_then(|key| index.get(key))
                .into_iter()
                .flatten()
                .filter_map(|folder| candidate(task, folder));
            match (candidates.next(), candidates.next()) {
                (Some(change), None) => matched.push((task, change)),
                (None, _) => result.unmatched += 1,
                _ => result.ambiguous += 1,
            }
        }
    }
    let mut appearances = HashMap::<&str, usize>::new();
    for (_, change) in &matched {
        *appearances.entry(&change.new_path).or_default() += 1;
    }
    let competing: HashSet<_> = appearances
        .into_iter()
        .filter_map(|(path, count)| (count > 1).then_some(path.to_owned()))
        .collect();
    for (task, change) in matched {
        if competing.contains(&change.new_path) {
            result.ambiguous += 1;
            continue;
        }
        result.rows.push(Row {
            id: change.id.clone(),
            title: task.item.title.clone(),
            old_path: change.old_path.clone(),
            new_path: change.new_path.clone(),
        });
        changes.push(change);
    }
    Ok((result, changes))
}

#[tauri::command]
pub(crate) async fn preview_history_relink(
    window: WebviewWindow,
    queue: State<'_, Queue>,
    pending: State<'_, Pending>,
    ids: Vec<String>,
    single: bool,
) -> Result<Option<Preview>, String> {
    if ids.is_empty() || ids.len() > TASK_LIMIT || (single && ids.len() != 1) {
        return Err("每次可检查 1 到 500 条历史记录。".into());
    }
    let ids: HashSet<_> = ids.into_iter().collect();
    let tasks: Vec<_> = queue
        .snapshot()
        .tasks
        .into_iter()
        .filter(|task| task.status == Status::Done && ids.contains(&task.id))
        .collect();
    if tasks.is_empty() {
        return Err("找不到可检查的历史记录。".into());
    }
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title(if single {
            "选择成品所在的新文件夹"
        } else {
            "选择成品的新位置"
        })
        .pick_folder(move |folder| {
            let _ = send.send(folder);
        });
    let Some(root) = receive.await.map_err(|_| "无法选择文件夹。")? else {
        return Ok(None);
    };
    let root = root.into_path().map_err(|_| "请选择电脑上的本地文件夹。")?;
    let (preview, changes) =
        tauri::async_runtime::spawn_blocking(move || plan(tasks, &root, single))
            .await
            .map_err(|_| "无法核对成品的新位置。")??;
    *pending.0.lock().expect("pending relink") = Some((preview.token, changes));
    Ok(Some(preview))
}

#[tauri::command]
pub(crate) async fn confirm_history_relink(
    queue: State<'_, Queue>,
    pending: State<'_, Pending>,
    token: Uuid,
    ids: Vec<String>,
) -> Result<Receipt, String> {
    if ids.is_empty() || ids.len() > TASK_LIMIT {
        return Err("请选择需要重新关联的成品。".into());
    }
    let changes = {
        let mut stored = pending.0.lock().expect("pending relink");
        if stored.as_ref().is_none_or(|(active, _)| *active != token) {
            return Err("核对结果已失效，请重新选择文件夹。".into());
        }
        stored.take().expect("matched preview").1
    };
    let queue = queue.inner().clone();
    tauri::async_runtime::spawn_blocking(move || confirm(&queue, changes, ids))
        .await
        .map_err(|_| "无法更新历史成品位置。")?
}

pub(crate) fn confirm(
    queue: &Queue,
    changes: Vec<Change>,
    ids: Vec<String>,
) -> Result<Receipt, String> {
    let ids: HashSet<_> = ids.into_iter().collect();
    let selected = ids.len();
    let valid = changes
        .into_iter()
        .filter(|change| ids.contains(&change.id))
        .filter_map(|change| {
            let task = queue.finished_task(&change.id).ok()?;
            if task.output_path.as_deref() != Some(&change.old_path) || !needs_relink(&task) {
                return None;
            }
            candidate(&task, &change.folder).filter(|ready| ready.new_path == change.new_path)
        })
        .collect();
    let updated = queue.apply_relinked_outputs(valid)?;
    Ok(Receipt {
        updated,
        skipped: selected - updated,
    })
}
