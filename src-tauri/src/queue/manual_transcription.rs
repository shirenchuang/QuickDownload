use super::Queue;
use crate::{
    batch_media::Source, batch_transcription::VideoMode, model::Status, output_inventory,
    transcription,
};
use rusqlite::{params, types::Type, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SAVE_ERROR: &str = "无法保存后台转写任务。";
const READ_ERROR: &str = "无法读取后台转写任务。";
const UNAVAILABLE_FILE: &str = "转写成品已移动或无法读取。";

#[derive(Clone, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Work {
    Transcription {
        #[serde(flatten)]
        output: transcription::OutputOptions,
        video: Option<VideoMode>,
        translate_to_chinese: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bilingual: bool,
        audio_stream: Option<usize>,
        language: transcription::Language,
    },
    Translation {
        skip_existing: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        bilingual: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        embedded_track: Option<usize>,
    },
    SavedSubtitleVideo {
        subtitle: String,
        video: VideoMode,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Phase {
    Running,
    Interrupted,
    Stopped,
    Finished,
    Failed,
}

impl Phase {
    fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Interrupted => "interrupted",
            Self::Stopped => "stopped",
            Self::Finished => "finished",
            Self::Failed => "failed",
        }
    }

    fn from_row(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Self> {
        let phase = row.get_ref(index)?.as_str()?;
        match phase {
            "running" => Ok(Self::Running),
            "interrupted" => Ok(Self::Interrupted),
            "stopped" => Ok(Self::Stopped),
            "finished" => Ok(Self::Finished),
            "failed" => Ok(Self::Failed),
            _ => Err(rusqlite::Error::InvalidQuery),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Job {
    pub(crate) id: Uuid,
    pub(crate) work: Work,
    destination: Option<PathBuf>,
    entries: Vec<Entry>,
    error: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Entry {
    source: Source,
    local: Option<PathBuf>,
    files: Vec<PathBuf>,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    id: Uuid,
    kind: &'static str,
    phase: Phase,
    versions_in_history: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    can_keep_original_language: bool,
    sources: Vec<SourceSummary>,
    error: Option<String>,
}

#[derive(Serialize)]
struct SourceSummary {
    #[serde(flatten)]
    source: Source,
    files: Vec<String>,
    error: Option<String>,
}

impl Job {
    pub(crate) fn new(
        id: Uuid,
        work: Work,
        sources: Vec<Source>,
        local: &HashMap<Uuid, PathBuf>,
        destination: Option<PathBuf>,
    ) -> Result<Self, String> {
        let entries = sources
            .into_iter()
            .map(|source| {
                let local = match &source {
                    Source::History { .. } => None,
                    Source::Local { local_id, .. } => Some(
                        local
                            .get(local_id)
                            .cloned()
                            .ok_or("已找不到选中的本机文件，请重新选择。")?,
                    ),
                };
                Ok::<_, &str>(Entry {
                    source,
                    local,
                    files: Vec::new(),
                    error: None,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            id,
            work,
            destination,
            entries,
            error: None,
        })
    }

    pub(crate) fn pending_sources(&self) -> Vec<Source> {
        self.entries
            .iter()
            .filter(|entry| entry.files.is_empty())
            .map(|entry| entry.source.clone())
            .collect()
    }

    pub(crate) fn saved_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| !entry.files.is_empty())
            .count()
    }

    pub(crate) fn local_files(&self) -> HashMap<Uuid, PathBuf> {
        self.entries
            .iter()
            .filter_map(|entry| match (&entry.source, &entry.local) {
                (Source::Local { local_id, .. }, Some(path)) => Some((*local_id, path.clone())),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn destination(&self) -> Option<&Path> {
        self.destination.as_deref()
    }

    fn summary(self, phase: Phase) -> Summary {
        let kind = match self.work {
            Work::Transcription { .. } => "transcription",
            Work::Translation { .. } => "translation",
            Work::SavedSubtitleVideo { .. } => "savedSubtitleVideo",
        };
        let phase = if self.saved_count() == self.entries.len() {
            Phase::Finished
        } else {
            phase
        };
        Summary {
            id: self.id,
            kind,
            phase,
            versions_in_history: self.destination.is_none(),
            can_keep_original_language: matches!(
                self.work,
                Work::Transcription {
                    translate_to_chinese: true,
                    ..
                }
            ),
            error: self.error,
            sources: self
                .entries
                .into_iter()
                .map(|entry| SourceSummary {
                    source: entry.source,
                    files: entry
                        .files
                        .iter()
                        .map(|path| transcription::output_name(path))
                        .collect(),
                    error: entry.error,
                })
                .collect(),
        }
    }
}

pub(super) fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS manual_transcription_jobs (
             id TEXT NOT NULL PRIMARY KEY,
             phase TEXT NOT NULL,
             payload TEXT NOT NULL
         );
         UPDATE manual_transcription_jobs SET phase = 'interrupted' WHERE phase = 'running';",
    )
}

fn encode(job: &Job) -> rusqlite::Result<String> {
    serde_json::to_string(job)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

fn read_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Job, Phase)> {
    let payload = row.get_ref(0)?.as_str()?;
    let job = serde_json::from_str(payload).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, Type::Text, Box::new(error))
    })?;
    Ok((job, Phase::from_row(row, 1)?))
}

fn fetch(db: &Connection, id: Uuid) -> rusqlite::Result<Option<(Job, Phase)>> {
    db.query_row(
        "SELECT payload, phase FROM manual_transcription_jobs WHERE id = ?1",
        [id.to_string()],
        read_job,
    )
    .optional()
}

fn save(db: &Connection, job: &Job, phase: Phase) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE manual_transcription_jobs SET payload = ?1, phase = ?2 WHERE id = ?3",
        params![encode(job)?, phase.as_str(), job.id.to_string()],
    )?;
    Ok(())
}

fn pending_local_job(
    db: &Connection,
    id: Uuid,
    local_id: Uuid,
) -> Result<(Job, Phase, usize), String> {
    let (job, phase) = fetch(db, id)
        .map_err(|_| READ_ERROR)?
        .ok_or("找不到这个转写任务。")?;
    if matches!(phase, Phase::Running | Phase::Finished) {
        return Err("请在任务停止后重新选择待处理文件。".into());
    }
    let index = job.entries.iter().position(|entry| {
        entry.files.is_empty() && matches!(&entry.source, Source::Local { local_id: source_id, .. } if *source_id == local_id)
    }).ok_or("这个文件已处理或不在任务中。")?;
    Ok((job, phase, index))
}

pub(super) fn checkpoint(
    db: &Connection,
    id: Uuid,
    source: &Source,
    files: &[&Path],
) -> rusqlite::Result<()> {
    let (mut job, Phase::Running) = fetch(db, id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?
    else {
        return Err(rusqlite::Error::InvalidQuery);
    };
    let entry = job
        .entries
        .iter_mut()
        .find(|entry| entry.source == *source)
        .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if !entry.files.is_empty() || files.is_empty() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    entry.files = files.iter().map(|path| path.to_path_buf()).collect();
    entry.error = None;
    save(db, &job, Phase::Running)
}

impl Queue {
    pub(crate) fn save_manual_transcription_job(&self, job: &Job) -> Result<(), String> {
        let runtime = self.state.lock().expect("queue lock");
        let payload = encode(job).map_err(|_| SAVE_ERROR)?;
        runtime.db.execute(
            "INSERT INTO manual_transcription_jobs (id, phase, payload) VALUES (?1, 'running', ?2)",
            params![job.id.to_string(), payload],
        ).map_err(|_| SAVE_ERROR)?;
        Ok(())
    }

    pub(crate) fn list_manual_transcription_jobs(&self) -> Result<Vec<Summary>, String> {
        let runtime = self.state.lock().expect("queue lock");
        let mut statement = runtime
            .db
            .prepare("SELECT payload, phase FROM manual_transcription_jobs ORDER BY rowid DESC")
            .map_err(|_| READ_ERROR)?;
        let jobs = statement.query_map([], read_job).map_err(|_| READ_ERROR)?;
        jobs.map(|row| {
            row.map(|(job, phase)| job.summary(phase))
                .map_err(|_| READ_ERROR.into())
        })
        .collect()
    }

    pub(crate) fn resume_manual_transcription_job(
        &self,
        id: Uuid,
        original_language: bool,
    ) -> Result<Job, String> {
        let runtime = self.state.lock().expect("queue lock");
        let (mut job, phase) = fetch(&runtime.db, id)
            .map_err(|_| READ_ERROR)?
            .ok_or("找不到这个转写任务。")?;
        if matches!(phase, Phase::Running | Phase::Finished)
            || job.saved_count() == job.entries.len()
        {
            return Err("这个任务没有可继续处理的文件。".into());
        }
        if original_language {
            match &mut job.work {
                Work::Transcription {
                    translate_to_chinese,
                    bilingual,
                    ..
                } if *translate_to_chinese => {
                    *translate_to_chinese = false;
                    *bilingual = false;
                }
                _ => return Err("这项任务没有可切换的转写语言。".into()),
            }
        }
        job.error = None;
        for entry in &mut job.entries {
            entry.error = None;
        }
        save(&runtime.db, &job, Phase::Running).map_err(|_| SAVE_ERROR)?;
        Ok(job)
    }

    pub(crate) fn checkpoint_manual_transcription_file(
        &self,
        id: Uuid,
        source: &Source,
        files: &[&Path],
    ) -> Result<(), String> {
        let runtime = self.state.lock().expect("queue lock");
        checkpoint(&runtime.db, id, source, files).map_err(|_| SAVE_ERROR.into())
    }

    pub(crate) fn finish_manual_transcription_job(
        &self,
        id: Uuid,
        stopped: bool,
        interrupted: bool,
        error: Option<String>,
        failures: impl Iterator<Item = (Source, String)>,
    ) -> Result<(), String> {
        let runtime = self.state.lock().expect("queue lock");
        let (mut job, Phase::Running) = fetch(&runtime.db, id)
            .map_err(|_| READ_ERROR)?
            .ok_or("找不到这个转写任务。")?
        else {
            return Err("这个转写任务状态已变更。".into());
        };
        for (source, error) in failures {
            if let Some(entry) = job.entries.iter_mut().find(|entry| entry.source == source) {
                entry.error = Some(error);
            }
        }
        job.error = error;
        let phase = if job.saved_count() == job.entries.len() {
            Phase::Finished
        } else if interrupted {
            Phase::Interrupted
        } else if stopped {
            Phase::Stopped
        } else {
            Phase::Failed
        };
        save(&runtime.db, &job, phase).map_err(|_| SAVE_ERROR.into())
    }

    pub(crate) fn manual_transcription_file(
        &self,
        id: Uuid,
        source_index: usize,
        file_index: usize,
    ) -> Result<PathBuf, String> {
        let runtime = self.state.lock().expect("queue lock");
        let (job, _) = fetch(&runtime.db, id)
            .map_err(|_| READ_ERROR)?
            .ok_or("找不到这个转写任务。")?;
        let (entry, path) = job
            .entries
            .get(source_index)
            .and_then(|entry| entry.files.get(file_index).map(|path| (entry, path)))
            .ok_or(UNAVAILABLE_FILE)?;
        if let (None, Source::History { task_id, name }) = (&job.destination, &entry.source) {
            if let Some(task) = runtime
                .snapshot
                .tasks
                .iter()
                .find(|task| task.id == *task_id && task.status == Status::Done)
            {
                // Existing jobs store absolute paths. Their registered files share the
                // source's relative directory, including chapters and their sidecars.
                let leaf = path
                    .file_name()
                    .and_then(|leaf| leaf.to_str())
                    .ok_or(UNAVAILABLE_FILE)?;
                let relative = name
                    .rsplit_once('/')
                    .map_or_else(|| leaf.to_owned(), |(folder, _)| format!("{folder}/{leaf}"));
                let registered = match job.work {
                    Work::Transcription { .. } | Work::SavedSubtitleVideo { .. } => task
                        .transcription_sources
                        .get(&relative)
                        .is_some_and(|source| source.name == *name),
                    Work::Translation {
                        bilingual,
                        embedded_track,
                        ..
                    } => {
                        task.subtitle_translations.get(&relative) == Some(name)
                            && task.bilingual_subtitle_translations.contains(&relative) == bilingual
                            && task.subtitle_translation_tracks.get(&relative).copied()
                                == embedded_track
                    }
                };
                if registered {
                    return output_inventory::file(task, &relative).map_err(|_| {
                        "转写成品已移动或无法读取。请在原成品详情中核对保存位置。".into()
                    });
                }
                return Err(UNAVAILABLE_FILE.into());
            }
        }
        if path.is_absolute()
            && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
        {
            Ok(path.clone())
        } else {
            Err(UNAVAILABLE_FILE.into())
        }
    }

    pub(crate) fn local_manual_transcription_source(
        &self,
        id: Uuid,
        local_id: Uuid,
    ) -> Result<(String, PathBuf), String> {
        let runtime = self.state.lock().expect("queue lock");
        let (job, _, index) = pending_local_job(&runtime.db, id, local_id)?;
        let entry = &job.entries[index];
        let path = entry.local.clone().ok_or("找不到原文件记录。")?;
        Ok((entry.source.name().to_owned(), path))
    }

    pub(crate) fn replace_local_manual_transcription_source(
        &self,
        id: Uuid,
        local_id: Uuid,
        previous: &Path,
        selected: PathBuf,
    ) -> Result<(), String> {
        let (discovered, mut paths) = crate::batch_media::discover_local(vec![selected])?;
        let Some(Source::Local {
            local_id: picked_id,
            name,
        }) = discovered.files.into_iter().next().map(|file| file.source)
        else {
            return Err(discovered
                .warnings
                .into_iter()
                .next()
                .unwrap_or_else(|| "请选择可读取的本机音频或视频文件。".into()));
        };
        let path = paths.remove(&picked_id).ok_or("无法读取所选文件。")?;
        let runtime = self.state.lock().expect("queue lock");
        let (mut job, phase, index) = pending_local_job(&runtime.db, id, local_id)?;
        if job.entries[index].local.as_deref() != Some(previous) {
            return Err("原文件位置已更新，请重新选择。".into());
        }
        if job
            .entries
            .iter()
            .enumerate()
            .any(|(other, entry)| other != index && entry.local.as_ref() == Some(&path))
        {
            return Err("所选文件已在这个转写任务中。".into());
        }
        let entry = &mut job.entries[index];
        entry.source = Source::Local { local_id, name };
        entry.local = Some(path);
        entry.error = None;
        save(&runtime.db, &job, phase).map_err(|_| SAVE_ERROR.into())
    }

    pub(crate) fn remove_manual_transcription_job(&self, id: Uuid) -> Result<(), String> {
        let runtime = self.state.lock().expect("queue lock");
        let removed = runtime
            .db
            .execute(
                "DELETE FROM manual_transcription_jobs WHERE id = ?1 AND phase <> 'running'",
                [id.to_string()],
            )
            .map_err(|_| SAVE_ERROR)?;
        if removed == 0 {
            return Err("找不到可移除的转写记录。".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{media, paused_queue};
    use super::*;
    use crate::{engine::published_dir, history_relink, model::Mode, smoke::options};
    use std::fs;

    #[test]
    fn resuming_in_the_original_language_keeps_completed_files_and_other_options() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let id = Uuid::new_v4();
        let local_ids = [Uuid::new_v4(), Uuid::new_v4()];
        let sources = local_ids
            .into_iter()
            .enumerate()
            .map(|(index, local_id)| Source::Local {
                local_id,
                name: format!("课程 {index}.mp4"),
            })
            .collect::<Vec<_>>();
        let local = local_ids
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, root.path().join(format!("课程 {index}.mp4"))))
            .collect();
        let work = Work::Transcription {
            output: transcription::OutputOptions {
                format: transcription::Format::Srt,
                include_transcript: true,
            },
            video: Some(VideoMode::Soft),
            translate_to_chinese: true,
            bilingual: true,
            audio_stream: Some(2),
            language: transcription::Language::En,
        };
        let saved = root.path().join("课程 0 - 双语转写.mkv");
        fs::write(&saved, "已生成的双语成品").unwrap();
        let job = Job::new(id, work, sources.clone(), &local, Some(root.path().into())).unwrap();
        queue.save_manual_transcription_job(&job).unwrap();
        assert!(queue.resume_manual_transcription_job(id, true).is_err());
        queue
            .checkpoint_manual_transcription_file(id, &sources[0], &[&saved])
            .unwrap();
        queue
            .finish_manual_transcription_job(
                id,
                false,
                false,
                Some("翻译服务不可用".into()),
                std::iter::empty(),
            )
            .unwrap();
        drop(queue);

        let queue = paused_queue(root.path());
        assert!(queue.list_manual_transcription_jobs().unwrap()[0].can_keep_original_language);
        let job = queue.resume_manual_transcription_job(id, true).unwrap();
        assert_eq!(job.pending_sources(), [sources[1].clone()]);
        assert_eq!(job.destination(), Some(root.path()));
        assert!(matches!(
            job.work,
            Work::Transcription {
                output: transcription::OutputOptions {
                    format: transcription::Format::Srt,
                    include_transcript: true
                },
                video: Some(VideoMode::Soft),
                translate_to_chinese: false,
                bilingual: false,
                audio_stream: Some(2),
                language: transcription::Language::En,
            }
        ));
        assert!(!queue.list_manual_transcription_jobs().unwrap()[0].can_keep_original_language);
        assert_eq!(queue.manual_transcription_file(id, 0, 0).unwrap(), saved);
        assert_eq!(fs::read_to_string(saved).unwrap(), "已生成的双语成品");
    }

    #[test]
    fn locates_saved_transcription_and_translation_after_relinking_and_reopening() {
        let root = tempfile::tempdir().unwrap();
        let queue = paused_queue(root.path());
        let mut recipe = options(Mode::Video);
        recipe.advanced.split_chapters = true;
        queue.enqueue(vec![media(1)], recipe).unwrap();
        let task = queue.snapshot().tasks.remove(0);
        let folder = published_dir(&task);
        let chapter = folder.join("章节");
        fs::create_dir_all(&chapter).unwrap();
        fs::write(folder.join("成品.mp4"), b"primary video").unwrap();
        let original = chapter.join("开场.mp4");
        fs::write(&original, b"chapter video").unwrap();
        let caption_name = "开场.en.srt";
        let caption = chapter.join(caption_name);
        fs::write(&caption, "1\n00:00:00,000 --> 00:00:01,000\nHello\n").unwrap();
        let translated_text = "1\n00:00:00,000 --> 00:00:01,000\n你好\n";
        let mut runtime = queue.state.lock().unwrap();
        let mut snapshot = runtime.snapshot.clone();
        snapshot.tasks[0].status = Status::Done;
        snapshot.tasks[0].output_path =
            Some(folder.join("成品.mp4").to_string_lossy().into_owned());
        runtime.commit(snapshot).unwrap();
        drop(runtime);

        let transcription_id = Uuid::new_v4();
        let chapter_name = "章节/开场.mp4";
        let source = Source::History {
            task_id: task.id.clone(),
            name: chapter_name.into(),
        };
        let work = Work::Transcription {
            output: transcription::OutputOptions {
                format: transcription::Format::Srt,
                include_transcript: true,
            },
            video: Some(VideoMode::Soft),
            translate_to_chinese: false,
            bilingual: false,
            audio_stream: None,
            language: transcription::Language::Auto,
        };
        queue
            .save_manual_transcription_job(
                &Job::new(transcription_id, work, vec![source], &HashMap::new(), None).unwrap(),
            )
            .unwrap();
        let video = chapter.join("开场 - 软字幕.mkv");
        let text = chapter.join("开场 - 转写.txt");
        fs::write(&video, b"captioned version").unwrap();
        fs::write(&text, b"transcript").unwrap();
        queue
            .record_transcription_files(
                &task.id,
                crate::model::TranscriptionSource {
                    name: chapter_name.into(),
                    stamp: None,
                    audio_stream: None,
                },
                &original,
                &[&video, &text],
                false,
                Some(transcription_id),
            )
            .unwrap();

        let translation_id = Uuid::new_v4();
        let subtitle = format!("章节/{caption_name}");
        let source = Source::History {
            task_id: task.id.clone(),
            name: subtitle.clone(),
        };
        queue
            .save_manual_transcription_job(
                &Job::new(
                    translation_id,
                    Work::Translation {
                        skip_existing: true,
                        bilingual: false,
                        embedded_track: None,
                    },
                    vec![source],
                    &HashMap::new(),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        let stamp = crate::automatic_transcription::SourceStamp::from_metadata(
            &caption.metadata().unwrap(),
        )
        .unwrap();
        let translation = queue
            .save_subtitle_translation(
                &task.id,
                &subtitle,
                &caption,
                stamp,
                translated_text,
                false,
                None,
                Some(translation_id),
            )
            .unwrap();
        assert_eq!(
            queue
                .manual_transcription_file(transcription_id, 0, 0)
                .unwrap(),
            video
        );

        let moved = root.path().join("换盘后改名的成品目录");
        fs::rename(&folder, &moved).unwrap();
        assert!(queue
            .manual_transcription_file(transcription_id, 0, 0)
            .is_err());
        let saved = queue.finished_task(&task.id).unwrap();
        let (_, changes) = history_relink::plan(vec![saved], &moved, true).unwrap();
        assert_eq!(changes.len(), 1);
        history_relink::confirm(&queue, changes, vec![task.id]).unwrap();
        fs::create_dir_all(&chapter).unwrap();
        fs::write(&video, b"unrelated file at the previous path").unwrap();
        drop(queue);

        let queue = paused_queue(root.path());
        let summaries = queue.list_manual_transcription_jobs().unwrap();
        let saved_translation = summaries.iter().find(|job| job.id == translation_id).unwrap();
        assert!(saved_translation.versions_in_history);
        for (id, index, path, bytes) in [
            (transcription_id, 0, video, b"captioned version".as_slice()),
            (transcription_id, 1, text, b"transcript".as_slice()),
            (translation_id, 0, translation, translated_text.as_bytes()),
        ] {
            let located = queue.manual_transcription_file(id, 0, index).unwrap();
            assert_eq!(located, moved.join("章节").join(path.file_name().unwrap()));
            assert_eq!(fs::read(&located).unwrap(), bytes);
        }
        fs::remove_file(moved.join("章节").join("开场 - 软字幕.mkv")).unwrap();
        assert!(queue
            .manual_transcription_file(transcription_id, 0, 0)
            .is_err());
    }
}
