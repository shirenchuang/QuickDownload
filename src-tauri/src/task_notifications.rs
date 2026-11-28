use crate::{
    automatic_transcription::State,
    batch_transcription::Receipt,
    model::{Status, Task},
    queue::Queue,
};
use std::{collections::HashMap, time::Duration};
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

#[derive(Clone, Copy)]
pub(crate) enum Work {
    Download,
    Transcription,
    Translation,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    finished: usize,
    needs_attention: usize,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    downloads: Counts,
    transcriptions: Counts,
    translations: Counts,
}

impl Summary {
    pub(crate) fn record(&mut self, work: Work, finished: bool) {
        let counts = match work {
            Work::Download => &mut self.downloads,
            Work::Transcription => &mut self.transcriptions,
            Work::Translation => &mut self.translations,
        };
        if finished {
            counts.finished += 1;
        } else {
            counts.needs_attention += 1;
        }
    }

    pub(crate) fn accumulate(&mut self, later: Self) {
        for (counts, later) in [
            (&mut self.downloads, later.downloads),
            (&mut self.transcriptions, later.transcriptions),
            (&mut self.translations, later.translations),
        ] {
            counts.finished += later.finished;
            counts.needs_attention += later.needs_attention;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    fn body(&self) -> String {
        let mut lines = Vec::new();
        for (name, counts) in [
            ("下载", &self.downloads),
            ("转写", &self.transcriptions),
            ("字幕翻译", &self.translations),
        ] {
            let mut parts = Vec::new();
            if counts.finished > 0 {
                parts.push(format!("完成 {} 项", counts.finished));
            }
            if counts.needs_attention > 0 {
                parts.push(format!("{} 项需处理", counts.needs_attention));
            }
            if !parts.is_empty() {
                lines.push(format!("{name}  {}", parts.join(" · ")));
            }
        }
        lines.join("\n")
    }
}

pub(crate) fn changes(before: &[Task], after: &[Task]) -> Summary {
    let active: HashMap<_, _> = before
        .iter()
        .filter(|job| {
            job.status.running()
                || job.publish_pending
                || matches!(job.automatic_transcription, Some(State::Running))
        })
        .map(|job| (job.id.as_str(), job))
        .collect();
    let mut summary = Summary::default();
    if active.is_empty() {
        return summary;
    }
    for job in after {
        let Some(old) = active.get(job.id.as_str()) else {
            continue;
        };
        if (old.status.running() || old.publish_pending) && old.status != job.status {
            match job.status {
                Status::Done => summary.record(Work::Download, true),
                Status::Failed | Status::Limited => summary.record(Work::Download, false),
                _ => {}
            }
        }
        if matches!(old.automatic_transcription, Some(State::Running)) {
            match job.automatic_transcription {
                Some(State::Finished) => summary.record(Work::Transcription, true),
                Some(State::Failed { .. }) => summary.record(Work::Transcription, false),
                _ => {}
            }
        }
    }
    summary
}

pub(crate) fn report_receipt(queue: &Queue, work: Work, receipt: &Receipt) {
    if !receipt.cancelled && !receipt.results.is_empty() {
        queue.report_task_outcome(work, receipt.results.iter().all(|row| row.error.is_none()));
    }
}

fn show(app: &AppHandle, title: &str, body: &str) -> Result<(), String> {
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|_| "无法发送系统提醒，请查看系统通知设置。".into())
}

#[tauri::command]
pub(crate) fn test_task_notification(app: AppHandle) -> Result<(), String> {
    show(
        &app,
        "QuickDownload 测试提醒",
        "后台任务有结果时会在这里提醒。",
    )
}

pub(crate) fn start(app: AppHandle, queue: Queue) {
    let changed = queue.task_notification_signal();
    tauri::async_runtime::spawn(async move {
        loop {
            changed.notified().await;
            tokio::time::sleep(Duration::from_secs(8)).await;
            let summary = queue.take_task_notifications();
            if !summary.is_empty()
                && app
                    .get_webview_window("main")
                    .is_some_and(|window| matches!(window.is_focused(), Ok(false)))
            {
                if let Err(error) = show(&app, "QuickDownload 任务结果", &summary.body()) {
                    eprintln!("{error}");
                }
            }
        }
    });
}
