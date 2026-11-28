use super::Queue;
use crate::{batch_media::Source, batch_transcription::VideoMode, transcription};
use rusqlite::{params, types::Type, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const SAVE_ERROR: &str = "无法保存后台转写任务。";
const READ_ERROR: &str = "无法读取后台转写任务。";

#[derive(Clone, Copy, Deserialize, Serialize)]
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
        audio_stream: Option<usize>,
        language: transcription::Language,
    },
    Translation {
        skip_existing: bool,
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
            versions_in_history: self.destination.is_none() && kind == "transcription",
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

    pub(crate) fn resume_manual_transcription_job(&self, id: Uuid) -> Result<Job, String> {
        let runtime = self.state.lock().expect("queue lock");
        let (mut job, phase) = fetch(&runtime.db, id)
            .map_err(|_| READ_ERROR)?
            .ok_or("找不到这个转写任务。")?;
        if matches!(phase, Phase::Running | Phase::Finished)
            || job.saved_count() == job.entries.len()
        {
            return Err("这个任务没有可继续处理的文件。".into());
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
        job.entries
            .get(source_index)
            .and_then(|entry| entry.files.get(file_index))
            .filter(|path| {
                path.is_absolute()
                    && std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
            })
            .cloned()
            .ok_or_else(|| "转写成品已移动或无法读取。".into())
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
