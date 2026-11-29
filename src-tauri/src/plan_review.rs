use crate::{
    engine::format_label, history_export::csv_row, model::MAX_SAFE_JSON_INTEGER, portable_file,
};
use chrono::{DateTime, SecondsFormat};
use serde::Deserialize;

const MAX_ITEMS: usize = 1000;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Queue,
    Duplicate,
    SaveAgain,
    Reuse,
    Archived,
    Filtered,
    Excluded,
    ExcludedNoAudio,
    ExcludedManually,
    PauseOnArchive,
    PauseOnFilter,
    AfterPause,
}

impl Action {
    fn label(&self) -> &'static str {
        match self {
            Self::Queue => "待入队",
            Self::Duplicate => "重复项",
            Self::SaveAgain => "另存重复项",
            Self::Reuse => "复用成品",
            Self::Archived => "归档命中",
            Self::Filtered => "预计筛选跳过",
            Self::Excluded => "已排除",
            Self::ExcludedNoAudio => "已排除 · 预计无音轨",
            Self::ExcludedManually => "已排除 · 本次不下载",
            Self::PauseOnArchive => "预计暂停 · 归档命中",
            Self::PauseOnFilter => "预计暂停 · 筛选未通过",
            Self::AfterPause => "预计暂停后处理",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    NotChecked,
    Reviewed,
    Filtered,
    MissingDetails,
    RateLimited,
}

impl Status {
    fn label(&self) -> &'static str {
        match self {
            Self::NotChecked => "未核对",
            Self::Reviewed => "已取得详情",
            Self::Filtered => "筛选未通过",
            Self::MissingDetails => "未取得详情",
            Self::RateLimited => "站点限流",
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReviewExport {
    includes_media: bool,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Row {
    title: String,
    source: String,
    source_index: Option<u32>,
    action: Action,
    status: Status,
    folder_name: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    sidecars: Vec<String>,
    #[serde(default)]
    tracks: Vec<String>,
    #[serde(default)]
    processing: Vec<String>,
    source_bytes: Option<u64>,
    #[serde(default)]
    approximate: bool,
    #[serde(default)]
    source_size_incomplete: bool,
    rate_limited_until: Option<u64>,
    warning: Option<String>,
}

impl ReviewExport {
    pub(crate) fn encode(self) -> Result<(usize, Vec<u8>), String> {
        let count = self.rows.len();
        if !(1..=MAX_ITEMS).contains(&count) {
            return Err(format!("每份核对报告可导出 1 到 {MAX_ITEMS} 项。"));
        }
        let mut output = b"\xef\xbb\xbf".to_vec();
        let write_error = |error| format!("无法生成下载计划核对报告。{error}");
        csv_row(
            &mut output,
            &[
                "计划顺序",
                "标题",
                "来源",
                "选集编号",
                "计划处理",
                "核对状态",
                "预计子目录",
                "预计主文件",
                "预计附属文件",
                "所选轨道",
                "预计处理方式",
                "源媒体字节数",
                "大小类型",
                "最早重试时间（UTC）",
                "核对提示",
            ],
        )
        .map_err(write_error)?;
        for (index, row) in self.rows.into_iter().enumerate() {
            let bytes = row
                .source_bytes
                .filter(|value| *value <= MAX_SAFE_JSON_INTEGER);
            let size_label = match bytes {
                Some(_) if row.source_size_incomplete && row.approximate => "部分轨道 · 估算",
                Some(_) if row.source_size_incomplete => "部分轨道 · 已知",
                Some(_) if row.approximate => "估算",
                Some(_) => "已知",
                None if self.includes_media && matches!(row.status, Status::Reviewed) => "未知",
                None => "",
            };
            let retry = row
                .rate_limited_until
                .and_then(|value| i64::try_from(value).ok())
                .and_then(|value| DateTime::from_timestamp(value, 0))
                .map(|value| value.to_rfc3339_opts(SecondsFormat::Secs, true));
            csv_row(
                &mut output,
                &[
                    &(index + 1).to_string(),
                    &format_label(&row.title, 300).unwrap_or_default(),
                    &format_label(&row.source, 120).unwrap_or_default(),
                    &row.source_index
                        .map(|value| value.to_string())
                        .unwrap_or_default(),
                    row.action.label(),
                    row.status.label(),
                    &format_label(row.folder_name.as_deref().unwrap_or_default(), 255)
                        .unwrap_or_default(),
                    &lines(&row.files),
                    &lines(&row.sidecars),
                    &lines(&row.tracks),
                    &lines(&row.processing),
                    &bytes.map(|value| value.to_string()).unwrap_or_default(),
                    size_label,
                    retry.as_deref().unwrap_or_default(),
                    &format_label(row.warning.as_deref().unwrap_or_default(), 4096)
                        .unwrap_or_default(),
                ],
            )
            .map_err(write_error)?;
            portable_file::check_size(output.len() as u64, "下载计划核对报告", MAX_BYTES)?;
        }
        Ok((count, output))
    }
}

fn lines(values: &[String]) -> String {
    values
        .iter()
        .filter_map(|value| format_label(value, 512))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn report_round_trips_order_multiline_cells_and_availability() {
        let request: ReviewExport = serde_json::from_value(json!({
            "includesMedia": true,
            "rows": [{
                "title": "＝1+1, \"标题\"", "source": "测试来源", "sourceIndex": 7,
                "action": "queue", "status": "reviewed", "folderName": "实验课",
                "files": ["第一段.mp4", "第二段.mp4"],
                "sidecars": ["字幕 · zh · 第一段.srt", "封面 · 封面.jpg"],
                "tracks": ["视频分轨 · h264", "音轨 · aac"],
                "processing": ["合并音视频轨道", "换容器"],
                "sourceBytes": 1024, "approximate": true
            }, {
                "title": "待查", "source": "测试来源", "action": "afterPause", "status": "rateLimited",
                "rateLimitedUntil": 1700000000, "warning": "HTTP 429"
            }, {
                "title": "未选", "source": "测试来源", "action": "excluded", "status": "filtered",
            }, {
                "title": "尚未核对", "source": "测试来源", "action": "queue", "status": "notChecked",
            }, {
                "title": "只有格式", "source": "测试来源", "action": "queue", "status": "reviewed",
                "tracks": ["格式 ID 18"],
            }, {
                "title": "分轨估算", "source": "测试来源", "action": "queue", "status": "reviewed",
                "sourceBytes": 2048, "approximate": true, "sourceSizeIncomplete": true,
            }, {
                "title": "无音轨素材", "source": "测试来源", "action": "excludedNoAudio", "status": "reviewed",
                "tracks": ["预计无音轨"],
            }, {
                "title": "本次略过", "source": "测试来源", "sourceIndex": 9, "action": "excludedManually",
                "status": "missingDetails", "warning": "暂时无法获取详情"
            }]
        })).unwrap();
        let (count, bytes) = request.encode().unwrap();
        assert_eq!(count, 8);
        assert!(bytes.starts_with(b"\xef\xbb\xbf"));
        assert!(bytes.ends_with(b"\r\n"));
        let mut reader = csv::Reader::from_reader(bytes.as_slice());
        let headings = reader.headers().unwrap().clone();
        let rows: Vec<_> = reader.records().map(|row| row.unwrap()).collect();
        assert_eq!(headings.len(), 15);
        let cell = |row: usize, label: &str| {
            let column = headings
                .iter()
                .position(|heading| heading == label)
                .unwrap();
            &rows[row][column]
        };
        assert_eq!(rows.len(), 8);
        assert_eq!(cell(7, "计划顺序"), "8");
        assert_eq!(cell(7, "选集编号"), "9");
        assert_eq!(cell(7, "计划处理"), "已排除 · 本次不下载");
        assert_eq!(cell(7, "核对提示"), "暂时无法获取详情");
        assert_eq!(cell(0, "标题"), "'＝1+1, \"标题\"");
        assert_eq!(cell(0, "选集编号"), "7");
        assert_eq!(cell(0, "预计子目录"), "实验课");
        assert_eq!(cell(0, "预计主文件"), "第一段.mp4\n第二段.mp4");
        assert_eq!(
            cell(0, "预计附属文件"),
            "字幕 · zh · 第一段.srt\n封面 · 封面.jpg"
        );
        assert_eq!(cell(0, "所选轨道"), "视频分轨 · h264\n音轨 · aac");
        assert_eq!(cell(0, "预计处理方式"), "合并音视频轨道\n换容器");
        assert_eq!(cell(0, "源媒体字节数"), "1024");
        assert_eq!(cell(0, "大小类型"), "估算");
        assert_eq!(cell(1, "计划顺序"), "2");
        assert_eq!(cell(1, "计划处理"), "预计暂停后处理");
        assert_eq!(cell(1, "核对状态"), "站点限流");
        assert_eq!(cell(1, "最早重试时间（UTC）"), "2023-11-14T22:13:20Z");
        assert_eq!(cell(1, "核对提示"), "HTTP 429");
        assert_eq!(cell(2, "计划处理"), "已排除");
        assert_eq!(cell(2, "核对状态"), "筛选未通过");
        assert_eq!(cell(3, "核对状态"), "未核对");
        assert_eq!(cell(3, "大小类型"), "");
        assert_eq!(cell(4, "大小类型"), "未知");
        assert_eq!(cell(5, "源媒体字节数"), "2048");
        assert_eq!(cell(5, "大小类型"), "部分轨道 · 估算");
        assert_eq!(cell(6, "计划处理"), "已排除 · 预计无音轨");
        assert_eq!(cell(6, "核对状态"), "已取得详情");
        assert_eq!(cell(6, "所选轨道"), "预计无音轨");
    }

    #[test]
    fn report_rejects_unexpected_source_fields_and_excess_rows() {
        let row = json!({"title":"作品","source":"来源","action":"queue","status":"notChecked"});
        for field in ["url", "destination", "key"] {
            let mut unexpected = row.clone();
            unexpected[field] = json!("private");
            assert!(serde_json::from_value::<ReviewExport>(json!({
                "includesMedia":true,"rows":[unexpected]
            }))
            .is_err());
        }
        let request: ReviewExport = serde_json::from_value(json!({
            "includesMedia": true, "rows": vec![row; MAX_ITEMS + 1]
        }))
        .unwrap();
        assert!(request.encode().unwrap_err().contains("1000"));
    }
}
