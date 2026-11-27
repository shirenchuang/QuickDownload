use crate::model::{DownloadOptions, MediaItem, Mode};
use serde_json::Value;
use std::path::Path;

pub(crate) const SUFFIX: &str = ".live_chat.json";
pub(crate) const PROTOCOL: &str = "youtube_live_chat_replay";
pub(crate) const MISSING: &str =
    "来源当前没有可下载的 YouTube 回放聊天。请确认回放已开放聊天记录。";
const NOT_ACTIVE: &str = "live_status!='is_live' & live_status!='is_upcoming'";

pub(crate) fn is_youtube(item: &MediaItem) -> bool {
    crate::site_limits::site_for_url(&item.url).as_deref() == Some("youtube.com")
}

pub(crate) fn validate_source(item: &MediaItem) -> Result<(), String> {
    if !is_youtube(item) {
        return Err("回放聊天下载支持 YouTube 链接。".into());
    }
    if matches!(item.live_status.as_deref(), Some("is_live" | "is_upcoming")) {
        return Err("请等待直播结束并开放聊天回放后，再保存聊天记录。".into());
    }
    Ok(())
}

pub(crate) fn available(document: &Value) -> bool {
    document["subtitles"]["live_chat"]
        .as_array()
        .is_some_and(|tracks| {
            tracks
                .iter()
                .any(|track| track["ext"] == "json" && track["protocol"] == PROTOCOL)
        })
}

pub(crate) fn selection_arguments(options: &DownloadOptions, item: &MediaItem) -> Vec<String> {
    let mut args = options.selection.media_arguments(item);
    if options.mode == Mode::Chat {
        let mut guarded = false;
        for argument in &mut args {
            if argument.starts_with("--match-filters=") {
                argument.push_str(" & ");
                argument.push_str(NOT_ACTIVE);
                guarded = true;
            }
        }
        if !guarded {
            args.push(format!("--match-filters={NOT_ACTIVE}"));
        }
    }
    args
}

pub(crate) fn is_chat_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(SUFFIX))
}
