use super::{
    archive, archive_db_error, attach_download_batch, effective_recipe, equivalent_output,
    new_task, output_directories, same_destination, task_destination, validate_clip_bounds,
    DownloadBatch, DownloadOptions, MediaItem, Queue, Snapshot, Task, Value,
};
use crate::task_file::{self, TaskRecipe};
use serde::Serialize;
use std::{collections::HashMap, path::PathBuf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TaskFilePreview {
    pub rows: Vec<TaskFileRow>,
    checks_archive: bool,
}

#[derive(Serialize)]
pub(crate) struct TaskFileRow {
    destination: String,
    duplicate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct TaskFileResult {
    pub added: usize,
    pub skipped: usize,
}

struct TaskFileEntry {
    item: MediaItem,
    options: DownloadOptions,
    destination: PathBuf,
}

impl Queue {
    pub(crate) fn preview_task_file(
        &self,
        mut recipes: Vec<TaskRecipe>,
    ) -> Result<TaskFilePreview, String> {
        task_file::validate(&mut recipes)?;
        let runtime = self.state.lock().expect("queue lock");
        let (rows, additions) = plan_task_file(&runtime.snapshot, recipes);
        let checks_archive = !additions.is_empty()
            && archive::info(&runtime.db)
                .map_err(archive_db_error)?
                .skipping
            && additions
                .iter()
                .any(|entry| archive::eligible_media(&entry.options, &entry.item));
        Ok(TaskFilePreview {
            rows,
            checks_archive,
        })
    }

    pub(crate) fn add_task_file(
        &self,
        mut recipes: Vec<TaskRecipe>,
    ) -> Result<TaskFileResult, String> {
        task_file::validate(&mut recipes)?;
        let mut runtime = self.state.lock().expect("queue lock");
        let (rows, additions) = plan_task_file(&runtime.snapshot, recipes);
        let result = TaskFileResult {
            added: additions.len(),
            skipped: rows.len() - additions.len(),
        };
        if additions.is_empty() {
            return Ok(result);
        }
        let mut next = runtime.snapshot.clone();
        let mut reserved = output_directories(&next.tasks);
        let mut tasks = additions
            .into_iter()
            .map(|entry| new_task(entry.item, entry.options, entry.destination, &mut reserved))
            .collect::<Result<Vec<_>, _>>()?;
        if rows.len() > 1 {
            attach_download_batch(
                &mut next,
                &mut tasks,
                DownloadBatch::default(),
                result.skipped,
                0,
            );
        }
        next.tasks.extend(tasks);
        runtime.commit(next)?;
        drop(runtime);
        self.kick();
        Ok(result)
    }
}

fn plan_task_file(
    snapshot: &Snapshot,
    recipes: Vec<TaskRecipe>,
) -> (Vec<TaskFileRow>, Vec<TaskFileEntry>) {
    let mut existing = HashMap::<String, Vec<&Task>>::new();
    for task in &snapshot.tasks {
        if task.batch_merge.is_none() {
            existing.entry(task.item.identity()).or_default().push(task);
        }
    }
    let mut planned = HashMap::<String, Vec<(PathBuf, Value)>>::new();
    let mut rows = Vec::with_capacity(recipes.len());
    let mut additions = Vec::new();
    for recipe in recipes {
        let (item, options) = recipe.into_item_and_options();
        let destination = task_destination(&item, &snapshot.settings);
        let mut row = TaskFileRow {
            destination: destination.to_string_lossy().into_owned(),
            duplicate: false,
            reason: None,
        };
        let result = snapshot
            .settings
            .connection
            .validate_download_speed(&options.transfer)
            .and_then(|()| crate::live_recording::validate_source(&options, &item))
            .and_then(|()| validate_clip_bounds(&item, &options.clip_ranges()))
            .and_then(|()| effective_recipe(&options, &item));
        match result {
            Ok(recipe) => {
                let identity = item.identity();
                let earlier = planned.entry(identity.clone()).or_default();
                row.duplicate = earlier.iter().any(|(path, previous)| {
                    previous == &recipe && same_destination(path, &destination)
                }) || existing.get(&identity).is_some_and(|tasks| {
                    tasks
                        .iter()
                        .any(|task| equivalent_output(task, &item, &destination, &recipe))
                });
                if !row.duplicate {
                    earlier.push((destination.clone(), recipe));
                    additions.push(TaskFileEntry {
                        item,
                        options,
                        destination,
                    });
                }
            }
            Err(reason) => row.reason = Some(reason),
        }
        rows.push(row);
    }
    (rows, additions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Tools,
        model::{FolderBy, Mode, Settings, Status},
        playlist::PlaylistRange,
        smoke::options,
    };
    use std::{fs, path::Path, time::Duration};

    #[test]
    #[ignore = "requires bundled tools and the local media fixture"]
    fn exported_recipes_requeue_with_new_local_settings_and_download_the_selected_streams() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let base = std::env::var("QD_TEST_BASE_URL").unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let cookie_file = root.path().join("source-cookies.txt");
            let target_cookie_file = root.path().join("target-cookies.txt");
            let cookies = "# Netscape HTTP Cookie File\n127.0.0.1\tFALSE\t/\tFALSE\t0\tplaylist_fixture\tallowed\n";
            fs::write(&cookie_file, cookies).unwrap();
            fs::write(&target_cookie_file, cookies).unwrap();
            let settings = Settings {
                destination: root
                    .path()
                    .join("source-downloads")
                    .to_string_lossy()
                    .into_owned(),
                concurrency: 2,
                connection: crate::connection::Connection {
                    direct: true,
                    cookie_file: Some(cookie_file.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                transcription: Default::default(),
                folder_by: FolderBy::Flat,
            };
            let source = Queue::open(
                &root.path().join("source.sqlite3"),
                settings.clone(),
                tools.clone(),
            )
            .unwrap();
            source.set_paused(true).unwrap();
            let index = PlaylistRange::new(2, 2).unwrap();
            let playlist = tools
                .analyze_playlist_page(
                    &format!("{base}/playlist.html"),
                    index,
                    &settings.connection,
                )
                .await
                .unwrap()
                .result
                .items
                .remove(0);
            assert_eq!(playlist.playlist_index, Some(2));
            assert_eq!(
                playlist.playlist_title.as_deref(),
                Some("QuickDownload local playlist")
            );
            let mut hls = tools
                .analyze(
                    vec![format!("{base}/master-multi-audio.m3u8")],
                    &settings.connection,
                )
                .await
                .unwrap()
                .items
                .remove(0);
            hls.thumbnail = Some("https://example.test/image?token=thumbnail-secret".into());
            let mut video = options(Mode::Video);
            video.container = "mkv".into();
            video.advanced.format_selector = Some("1200+audio-French".into());
            video.advanced.embed_metadata = true;
            let mut audio = options(Mode::Audio);
            audio.audio_format = "wav".into();
            assert_eq!(source.enqueue(vec![playlist], audio).unwrap().added, 1);
            assert_eq!(source.enqueue(vec![hls], video).unwrap().added, 1);
            let source_snapshot = source.snapshot();
            let encoded =
                task_file::encode(source_snapshot.tasks.iter().map(TaskRecipe::from).collect())
                    .unwrap();
            let json = std::str::from_utf8(&encoded).unwrap();
            assert!(![
                "source-downloads",
                "source-cookies",
                "target-cookies",
                "thumbnail-secret",
                "outputPath",
                "completedAt"
            ]
            .iter()
            .any(|text| json.contains(text)));
            let path = root.path().join("export.json");
            crate::portable_file::write_json(&path, &encoded, "任务文件").unwrap();
            let loaded = task_file::read_import(&path).unwrap();
            let task_json: serde_json::Value = serde_json::to_value(loaded).unwrap();
            let recipes: Vec<TaskRecipe> =
                serde_json::from_value(task_json["tasks"].clone()).unwrap();
            assert_eq!(recipes[0].playlist_index, Some(2));
            assert_eq!(
                recipes[1].options.advanced.format_selector(),
                Some("1200+audio-French")
            );
            let playlist_for_preview = &source_snapshot.tasks[0];
            let settings = Settings {
                destination: root
                    .path()
                    .join("target-downloads")
                    .to_string_lossy()
                    .into_owned(),
                folder_by: FolderBy::SourcePlaylist,
                connection: crate::connection::Connection {
                    cookie_file: None,
                    site_logins: [(
                        crate::site_limits::site_for_url(&base).unwrap(),
                        crate::connection::SiteLogin::File {
                            path: target_cookie_file.to_string_lossy().into_owned(),
                        },
                    )]
                    .into(),
                    speed_limit_kib: Some(8192),
                    ..settings.connection
                },
                ..settings
            };
            let simulated = tools
                .simulate_download_plan(
                    vec![playlist_for_preview.item.clone()],
                    playlist_for_preview.options.clone(),
                    settings.connection.clone(),
                    None,
                )
                .await
                .unwrap();
            let report = serde_json::to_value(simulated).unwrap();
            assert!(
                report["rows"][0]["files"]
                    .as_array()
                    .is_some_and(|files| !files.is_empty()),
                "{report}"
            );
            let scan = tools
                .scan_subscription(
                    &format!("{base}/playlist.html"),
                    2,
                    None,
                    &settings.connection,
                )
                .await
                .unwrap();
            assert_eq!(scan.analysis.items.len(), 2, "{:?}", scan.analysis.warnings);
            let database = root.path().join("target.sqlite3");
            let target = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            target.set_paused(true).unwrap();
            let mut preview_items = recipes.clone();
            preview_items.push(recipes[0].clone());
            let mut locally_incompatible = recipes[1].clone();
            locally_incompatible.options.transfer.throttled_rate_kib = Some(8192);
            preview_items.push(locally_incompatible);
            let preview = target.preview_task_file(preview_items.clone()).unwrap();
            assert!(!preview.rows[0].duplicate);
            assert!(!preview.rows[1].duplicate);
            assert!(preview.rows[2].duplicate);
            assert!(preview.rows[3].reason.as_ref().unwrap().contains("限速"));
            assert!(preview.rows[0]
                .destination
                .starts_with(&settings.destination));
            assert!(
                Path::new(&preview.rows[0].destination).ends_with("QuickDownload local playlist")
            );
            assert!(Path::new(&preview.rows[1].destination).ends_with("未归入合集"));
            assert!(target.snapshot().tasks.is_empty());
            let invalid = TaskRecipe {
                playlist_index: Some(0),
                ..recipes[1].clone()
            };
            assert!(target
                .add_task_file(vec![recipes[0].clone(), invalid])
                .is_err());
            assert!(target.snapshot().tasks.is_empty());
            let added = target.add_task_file(preview_items).unwrap();
            assert_eq!((added.added, added.skipped), (2, 2));
            let repeated = target.add_task_file(recipes).unwrap();
            assert_eq!((repeated.added, repeated.skipped), (0, 2));
            drop(target);
            let target = Queue::open(&database, source.settings(), tools.clone()).unwrap();
            assert_eq!(target.settings().connection, settings.connection);
            assert_eq!(target.snapshot().tasks[0].item.playlist_index, Some(2));
            target.set_paused(false).unwrap();
            let tasks = tokio::time::timeout(Duration::from_secs(32), async {
                loop {
                    let tasks = target.snapshot().tasks;
                    if tasks
                        .iter()
                        .all(|task| matches!(task.status, Status::Done | Status::Failed))
                    {
                        break tasks;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            assert!(
                tasks.iter().all(|task| task.status == Status::Done),
                "{tasks:?}"
            );
            let audio = target.output_path(&tasks[0].id).unwrap();
            let video = target.output_path(&tasks[1].id).unwrap();
            assert!(audio.starts_with(&preview.rows[0].destination));
            assert!(video.starts_with(&preview.rows[1].destination));
            assert_eq!(audio.extension().and_then(|ext| ext.to_str()), Some("wav"));
            assert_eq!(video.extension().and_then(|ext| ext.to_str()), Some("mkv"));
            let (_, ffprobe) = tools.ffmpeg_tools().unwrap();
            let probe = std::process::Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-select_streams",
                    "a",
                    "-show_entries",
                    "stream_tags=language",
                    "-of",
                    "default=nw=1:nk=1",
                ])
                .arg(video)
                .output()
                .unwrap();
            assert!(probe.status.success());
            let language = String::from_utf8_lossy(&probe.stdout);
            assert!(
                matches!(language.trim(), "fr" | "fra" | "fre"),
                "{language}"
            );
        });
    }
}
