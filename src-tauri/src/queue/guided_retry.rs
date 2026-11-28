use super::{
    commit_retry_replacements, discard_retry_staging, index_task_outputs, new_retry_task,
    now_seconds, output_directories, plan_retry, retry_staging_directory, retry_trace,
    validate_retry_target, PlannedItem, Queue, Snapshot,
};
use crate::{
    diagnostics::{RetryChange, RetryEdit},
    model::{Status, Task},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const MAX_TASKS: usize = 1000;

#[derive(Serialize)]
pub(crate) struct GuidedRetryPreview {
    rows: Vec<GuidedRetryRow>,
}

#[derive(Serialize)]
struct GuidedRetryRow {
    id: String,
    title: String,
    source: String,
    #[serde(flatten)]
    decision: Decision,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Decision {
    Ready { changes: Vec<RetryChange> },
    Skipped { reason: String },
}

#[derive(Deserialize)]
pub(crate) struct GuidedRetryRequest {
    id: String,
    changes: Vec<RetryChange>,
}

#[derive(Serialize)]
pub(crate) struct GuidedRetryResult {
    applied: usize,
    skipped: Vec<GuidedRetryRow>,
}

struct Guide {
    edit: RetryEdit,
    planned: PlannedItem,
    scheduled_at: Option<u64>,
}

impl GuidedRetryRow {
    fn for_task(task: &Task, decision: Decision) -> Self {
        Self {
            id: task.id.clone(),
            title: task.item.title.clone(),
            source: task.item.source.clone(),
            decision,
        }
    }

    fn missing(id: String) -> Self {
        Self {
            id,
            title: "任务已移除".into(),
            source: String::new(),
            decision: Decision::Skipped {
                reason: "原任务已不存在或已用其他设置重新排队。".into(),
            },
        }
    }
}

fn validate_count(count: usize) -> Result<(), String> {
    if !(1..=MAX_TASKS).contains(&count) {
        return Err(format!("每次请选择 1 到 {MAX_TASKS} 项失败任务。"));
    }
    Ok(())
}

fn plan_guided_retry(
    snapshot: &Snapshot,
    existing: &HashMap<String, Vec<usize>>,
    task: &Task,
    worker_active: bool,
    confirmed: Option<&[RetryChange]>,
    now: u64,
) -> Result<Guide, String> {
    if task.status != Status::Failed {
        return Err("任务状态已变化，请重新核对。".into());
    }
    validate_retry_target(task, worker_active)?;
    if task.rate_limited_until.is_some_and(|until| until > now) {
        return Err("该来源仍在等待恢复，请稍后处理。".into());
    }
    let trace = retry_trace(task);
    let edit = trace
        .retry_edit(&task.options)
        .ok_or_else(|| trace.recovery().to_owned())?;
    if confirmed.is_some_and(|changes| changes != edit.changes) {
        return Err("建议已变化，请重新核对。".into());
    }
    let scheduled_at = task.scheduled_at.filter(|at| *at > now);
    let planned = plan_retry(
        snapshot,
        existing,
        task,
        task.item.clone(),
        &edit.options,
        Some(Path::new(&task.destination)),
        scheduled_at,
    )?;
    Ok(Guide {
        edit,
        planned,
        scheduled_at,
    })
}

impl Queue {
    pub(crate) fn preview_guided_retries(
        &self,
        ids: Vec<String>,
    ) -> Result<GuidedRetryPreview, String> {
        validate_count(ids.len())?;
        let (snapshot, busy) = {
            let runtime = self.state.lock().expect("queue lock");
            (
                runtime.snapshot.clone(),
                runtime
                    .workers
                    .keys()
                    .chain(&runtime.moving_tasks)
                    .cloned()
                    .collect::<HashSet<_>>(),
            )
        };
        let existing = index_task_outputs(&snapshot.tasks);
        let tasks: HashMap<_, _> = snapshot
            .tasks
            .iter()
            .map(|task| (task.id.as_str(), task))
            .collect();
        let mut seen = HashSet::new();
        let now = now_seconds();
        let mut rows = Vec::new();
        for id in ids {
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(task) = tasks.get(id.as_str()) else {
                rows.push(GuidedRetryRow::missing(id));
                continue;
            };
            let decision = match plan_guided_retry(
                &snapshot,
                &existing,
                task,
                busy.contains(&id),
                None,
                now,
            ) {
                Ok(guide) => Decision::Ready {
                    changes: guide.edit.changes,
                },
                Err(reason) => Decision::Skipped { reason },
            };
            rows.push(GuidedRetryRow::for_task(task, decision));
        }
        Ok(GuidedRetryPreview { rows })
    }

    pub(crate) fn apply_guided_retries(
        &self,
        requests: Vec<GuidedRetryRequest>,
    ) -> Result<GuidedRetryResult, String> {
        validate_count(requests.len())?;
        let mut runtime = self.state.lock().expect("queue lock");
        let indices: HashMap<_, _> = runtime
            .snapshot
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| (task.id.as_str(), index))
            .collect();
        let mut next = runtime.snapshot.clone();
        let mut existing = index_task_outputs(&next.tasks);
        let mut reserved = output_directories(&next.tasks);
        let mut replacements = HashMap::new();
        let mut staging = Vec::new();
        let mut skipped = Vec::new();
        let mut seen = HashSet::new();
        let now = now_seconds();
        for request in requests {
            if !seen.insert(request.id.clone()) {
                continue;
            }
            let Some(&index) = indices.get(request.id.as_str()) else {
                skipped.push(GuidedRetryRow::missing(request.id));
                continue;
            };
            let original = &next.tasks[index];
            let replacement = plan_guided_retry(
                &next,
                &existing,
                original,
                runtime.workers.contains_key(&request.id) || runtime.moving_tasks.contains(&request.id),
                Some(&request.changes),
                now,
            )
            .and_then(|guide| {
                new_retry_task(
                    original,
                    guide.planned,
                    guide.edit.options,
                    true,
                    guide.scheduled_at,
                    &mut reserved,
                )
            });
            match replacement {
                Ok(task) => {
                    replacements.insert(request.id, task.id.clone());
                    staging.extend(retry_staging_directory(original));
                    existing
                        .entry(task.item.identity())
                        .or_default()
                        .push(index);
                    next.tasks[index] = task;
                }
                Err(reason) => skipped.push(GuidedRetryRow::for_task(
                    original,
                    Decision::Skipped { reason },
                )),
            }
        }
        if !replacements.is_empty() {
            commit_retry_replacements(&mut runtime, next, &replacements)?;
            drop(runtime);
            staging.into_iter().for_each(discard_retry_staging);
            self.kick();
        }
        Ok(GuidedRetryResult {
            applied: replacements.len(),
            skipped,
        })
    }
}
