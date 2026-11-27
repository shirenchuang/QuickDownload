use crate::{history_export::csv_row, model::MAX_SAFE_JSON_INTEGER};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, BufWriter, ErrorKind, Read, Seek, SeekFrom, Write},
    ops::ControlFlow,
    path::Path,
};

const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RECORD_BYTES: u64 = 4 * 1024 * 1024;
const PREVIEW_BYTES: usize = 8 * 1024;
const PAGE_SIZE: usize = 40;

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Filter {
    query: String,
    start_millis: Option<i64>,
    end_millis: Option<i64>,
}

impl Filter {
    fn query(&self) -> Result<String, String> {
        let query = self.query.trim();
        if query.chars().count() > 120 || query.chars().any(char::is_control) {
            return Err("聊天搜索最多支持 120 个字符的单行关键词。".into());
        }
        if [self.start_millis, self.end_millis]
            .into_iter()
            .flatten()
            .any(|bound| bound.unsigned_abs() > MAX_SAFE_JSON_INTEGER)
            || self
                .start_millis
                .zip(self.end_millis)
                .is_some_and(|(start, end)| start > end)
        {
            return Err("请输入有效的回放起止时间。".into());
        }
        Ok(query.to_lowercase())
    }

    fn matches(&self, message: &Message, query: &str) -> bool {
        let in_range = (self.start_millis.is_none() && self.end_millis.is_none())
            || message.offset_millis.is_some_and(|offset| {
                self.start_millis.is_none_or(|start| offset >= start)
                    && self.end_millis.is_none_or(|end| offset <= end)
            });
        in_range
            && (query.is_empty()
                || message
                    .author
                    .as_deref()
                    .is_some_and(|author| author.to_lowercase().contains(query))
                || message.text.to_lowercase().contains(query))
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cursor {
    byte: u64,
    action: usize,
    file_size: u64,
    modified_seconds: u64,
    modified_nanos: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum MessageKind {
    Text,
    PaidMessage,
    Membership,
    Sticker,
}

impl MessageKind {
    fn csv_label(self) -> &'static str {
        match self {
            Self::Text => "文字",
            Self::PaidMessage => "付费留言",
            Self::Membership => "会员消息",
            Self::Sticker => "超级贴纸",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    offset_millis: Option<i64>,
    author: Option<String>,
    kind: MessageKind,
    amount: Option<String>,
    text: String,
    truncated: bool,
}

fn text(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str().or_else(|| value["simpleText"].as_str()) {
        return (!text.trim().is_empty()).then(|| text.to_owned());
    }
    let text: String = value["runs"]
        .as_array()?
        .iter()
        .filter_map(|run| {
            run["text"].as_str().or_else(|| {
                let emoji = &run["emoji"];
                emoji["shortcuts"][0]
                    .as_str()
                    .or_else(|| emoji["emojiId"].as_str())
            })
        })
        .collect();
    (!text.trim().is_empty()).then_some(text)
}

fn offset(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse().ok())
        .filter(|value| value.unsigned_abs() <= MAX_SAFE_JSON_INTEGER)
}

fn message(action: &Value, offset_millis: Option<i64>) -> Option<Message> {
    let item = action
        .pointer("/addChatItemAction/item")
        .or_else(|| action.pointer("/replaceChatItemAction/replacementItem"))?;
    for (name, kind) in [
        ("liveChatTextMessageRenderer", MessageKind::Text),
        ("liveChatPaidMessageRenderer", MessageKind::PaidMessage),
        ("liveChatMembershipItemRenderer", MessageKind::Membership),
        ("liveChatPaidStickerRenderer", MessageKind::Sticker),
    ] {
        let Some(data) = item.get(name).filter(|value| value.is_object()) else {
            continue;
        };
        let body = text(&data["message"]).or_else(|| match kind {
            MessageKind::Membership => {
                text(&data["headerSubtext"]).or_else(|| text(&data["headerPrimaryText"]))
            }
            MessageKind::Sticker => {
                text(&data["sticker"]["accessibility"]["accessibilityData"]["label"])
                    .or_else(|| Some(kind.csv_label().into()))
            }
            MessageKind::PaidMessage => Some(kind.csv_label().into()),
            MessageKind::Text => None,
        })?;
        return Some(Message {
            offset_millis,
            author: text(&data["authorName"]),
            kind,
            amount: text(&data["purchaseAmountText"]),
            text: body,
            truncated: false,
        });
    }
    None
}

fn scan(
    path: &Path,
    cursor: Option<Cursor>,
    mut consume: impl FnMut(Message, Cursor) -> Result<ControlFlow<()>, String>,
) -> Result<(), String> {
    let read_error = "无法读取回放聊天文件，请刷新成品清单。";
    let stale_cursor = "聊天文件已变化，请重新搜索。";
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let mut file = options.open(path).map_err(|_| read_error)?;
    let metadata = file.metadata().map_err(|_| read_error)?;
    if !metadata.is_file() {
        return Err(read_error.into());
    }
    let file_size = metadata.len();
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .unwrap_or_default();
    let modified_seconds = modified.as_secs();
    let modified_nanos = modified.subsec_nanos();
    crate::portable_file::check_size(file_size, "回放聊天文件", MAX_FILE_BYTES)?;
    if let Some(cursor) = cursor {
        if cursor.file_size != file_size
            || cursor.byte >= file_size
            || cursor.modified_seconds != modified_seconds
            || cursor.modified_nanos != modified_nanos
        {
            return Err(stale_cursor.into());
        }
        if cursor.byte > 0 {
            file.seek(SeekFrom::Start(cursor.byte - 1))
                .map_err(|_| read_error)?;
            let mut previous = [0u8];
            file.read_exact(&mut previous).map_err(|_| read_error)?;
            if previous != [b'\n'] {
                return Err(stale_cursor.into());
            }
        }
    }
    let mut position = cursor.unwrap_or_default().byte;
    let mut input = BufReader::new(file);
    let mut line = Vec::new();
    let mut first_action = cursor.unwrap_or_default().action;
    loop {
        line.clear();
        let bytes = (&mut input)
            .take(MAX_RECORD_BYTES + 1)
            .read_until(b'\n', &mut line)
            .map_err(|_| read_error)? as u64;
        if bytes == 0 {
            break;
        }
        let byte = position;
        position += bytes;
        if bytes > MAX_RECORD_BYTES {
            return Err("回放聊天含有超过 4 MiB 的单行记录。".into());
        }
        if position > file_size {
            return Err(stale_cursor.into());
        }
        let raw = if byte == 0 {
            line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&line)
        } else {
            &line
        };
        let raw = raw.trim_ascii();
        if raw.is_empty() {
            continue;
        }
        let invalid = "回放聊天包含无效的 JSON 事件。可从成品清单定位原文件。";
        let event: Value = serde_json::from_slice(raw).map_err(|_| invalid)?;
        if !event.is_object() {
            return Err(invalid.into());
        }
        let replay = &event["replayChatItemAction"];
        let time = offset(&replay["videoOffsetTimeMsec"])
            .or_else(|| offset(&event["videoOffsetTimeMsec"]));
        let actions = replay["actions"]
            .as_array()
            .map_or_else(|| std::slice::from_ref(&event), Vec::as_slice);
        let start = std::mem::take(&mut first_action);
        if start > actions.len() {
            return Err(stale_cursor.into());
        }
        for (action, event) in actions.iter().enumerate().skip(start) {
            if let Some(message) = message(event, time) {
                if consume(
                    message,
                    Cursor {
                        byte,
                        action,
                        file_size,
                        modified_seconds,
                        modified_nanos,
                    },
                )?
                .is_break()
                {
                    return Ok(());
                }
            }
        }
    }
    if position != file_size {
        return Err(stale_cursor.into());
    }
    Ok(())
}

#[derive(Serialize)]
pub(crate) struct Page {
    rows: Vec<Message>,
    next: Option<Cursor>,
}

fn bound_preview(value: &mut String) -> bool {
    let truncated = value.len() > PREVIEW_BYTES;
    value.truncate(value.floor_char_boundary(PREVIEW_BYTES));
    truncated
}

pub(crate) fn page(path: &Path, filter: &Filter, cursor: Option<Cursor>) -> Result<Page, String> {
    let query = filter.query()?;
    let mut result = Page {
        rows: Vec::new(),
        next: None,
    };
    scan(path, cursor, |mut message, cursor| {
        if filter.matches(&message, &query) {
            if result.rows.len() == PAGE_SIZE {
                result.next = Some(cursor);
                return Ok(ControlFlow::Break(()));
            }
            message.truncated = bound_preview(&mut message.text);
            for field in [&mut message.author, &mut message.amount]
                .into_iter()
                .flatten()
            {
                bound_preview(field);
            }
            result.rows.push(message);
        }
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(result)
}

fn time_label(milliseconds: i64) -> String {
    let absolute = milliseconds.unsigned_abs();
    let sign = if milliseconds < 0 { "-" } else { "" };
    format!(
        "{sign}{:02}:{:02}:{:02}.{:03}",
        absolute / 3_600_000,
        (absolute / 60_000) % 60,
        (absolute / 1_000) % 60,
        absolute % 1_000
    )
}

pub(crate) fn export(source: &Path, destination: &Path, filter: &Filter) -> Result<usize, String> {
    let query = filter.query()?;
    if !destination.is_absolute()
        || !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
    {
        return Err("请选择使用 .csv 扩展名的本地文件。".into());
    }
    let directory = destination.parent().ok_or("无法确定聊天导出文件夹。")?;
    let mut draft = tempfile::NamedTempFile::new_in(directory)
        .map_err(|error| format!("无法创建回放聊天 CSV。{error}"))?;
    let mut writer = BufWriter::new(draft.as_file_mut());
    let write_error = |error| format!("无法写入回放聊天 CSV。{error}");
    writer
        .write_all(b"\xef\xbb\xbf")
        .and_then(|()| {
            csv_row(
                &mut writer,
                &["回放毫秒", "回放时间", "作者", "类型", "金额标注", "正文"],
            )
        })
        .map_err(write_error)?;
    let mut count = 0;
    scan(source, None, |message, _| {
        if filter.matches(&message, &query) {
            let time = message.offset_millis.map(time_label);
            if let Some(millis) = message.offset_millis {
                write!(writer, "{millis}").map_err(write_error)?;
            }
            writer.write_all(b",").map_err(write_error)?;
            csv_row(
                &mut writer,
                &[
                    time.as_deref().unwrap_or(""),
                    message.author.as_deref().unwrap_or(""),
                    message.kind.csv_label(),
                    message.amount.as_deref().unwrap_or(""),
                    &message.text,
                ],
            )
            .map_err(write_error)?;
            count += 1;
        }
        Ok(ControlFlow::Continue(()))
    })?;
    if count == 0 {
        return Err("没有符合筛选条件的聊天消息。".into());
    }
    writer.flush().map_err(write_error)?;
    drop(writer);
    draft.as_file().sync_all().map_err(write_error)?;
    draft.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == ErrorKind::AlreadyExists {
            "同名文件已存在，请使用新的文件名。".into()
        } else {
            format!("无法保存回放聊天 CSV。{}", error.error)
        }
    })?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn action(author: &str, body: &str) -> Value {
        json!({"addChatItemAction":{"item":{"liveChatTextMessageRenderer":{
            "authorName":{"simpleText": author}, "message":{"runs":[{"text":body},{"emoji":{"emojiId":"👏"}}]}
        }}}})
    }

    fn replay(timestamp: &str, actions: Vec<Value>) -> Value {
        json!({"replayChatItemAction":{"videoOffsetTimeMsec":timestamp,"actions":actions}})
    }

    #[test]
    fn cursor_preserves_matching_actions_when_pages_end_inside_a_line() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("讲座.live_chat.json");
        let mut file = fs::File::create(&source).unwrap();
        write!(
            file,
            "\u{feff}\n{}\r\n",
            replay(
                "1700",
                (0..85)
                    .map(|index| { action("田野", &format!("消息 {index}")) })
                    .collect()
            )
        )
        .unwrap();
        write!(file, "{}", replay("8000", vec![action("读者", "最后一条")])).unwrap();
        let filter = Filter::default();
        let first = page(&source, &filter, None).unwrap();
        assert_eq!(first.rows.len(), 40);
        assert_eq!(first.rows[0].text, "消息 0👏");
        assert_eq!(first.rows.last().unwrap().text, "消息 39👏");
        let cursor = first.next.unwrap();
        assert_eq!(cursor.action, 40);
        let serialized = serde_json::to_value(cursor).unwrap();
        assert_eq!(serialized["fileSize"], fs::metadata(&source).unwrap().len());
        let second = page(
            &source,
            &filter,
            Some(serde_json::from_value(serialized).unwrap()),
        )
        .unwrap();
        assert_eq!(second.rows[0].text, "消息 40👏");
        assert_eq!(second.rows.last().unwrap().text, "消息 79👏");
        let third = page(&source, &filter, second.next).unwrap();
        assert_eq!(third.rows.len(), 6);
        assert_eq!(third.rows[0].text, "消息 80👏");
        assert_eq!(third.rows.last().unwrap().offset_millis, Some(8000));
        assert!(third.next.is_none());

        let mut file = fs::OpenOptions::new().append(true).open(&source).unwrap();
        file.write_all(b"\n").unwrap();
        assert!(page(&source, &filter, first.next)
            .err()
            .unwrap()
            .contains("已变化"));
        let filter = Filter {
            start_millis: Some(8000),
            end_millis: Some(8000),
            ..Default::default()
        };
        assert_eq!(
            page(&source, &filter, None).unwrap().rows[0].text,
            "最后一条👏"
        );
    }

    #[test]
    fn export_keeps_full_text_and_signed_timeline_and_rejects_partial_files() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("回放.live_chat.json");
        let long = format!("=公式,\"原文\"\n{}字尾", "a".repeat(PREVIEW_BYTES));
        let pre = replay("-500", vec![action("=ÄRTIST", &long)]);
        let highlights = replay(
            "15000",
            vec![
                json!({"addChatItemAction":{"item":{"liveChatPaidMessageRenderer":{
                    "authorName":{"simpleText":"赞助人"}, "purchaseAmountText":{"simpleText":"¥100"},
                    "message":{"runs":[{"text":"支持这期！"}]}
                }}}}),
                json!({"replaceChatItemAction":{"replacementItem":{"liveChatMembershipItemRenderer":{
                    "headerSubtext":{"simpleText":"加入了会员"}
                }}}}),
                json!({"addChatItemAction":{"item":{"liveChatPaidStickerRenderer":{
                    "sticker":{"accessibility":{"accessibilityData":{"label":"挥手贴纸"}}}
                }}}}),
                json!({"markChatItemAsDeletedAction":{"targetItemId":"removed"}}),
            ],
        );
        let untimed = action("读者", "没有时间的聊天");
        let original = format!("{pre}\n{highlights}\n{untimed}\n");
        fs::write(&source, &original).unwrap();
        let all = page(&source, &Filter::default(), None).unwrap();
        assert_eq!(all.rows.len(), 5);
        assert_eq!(all.rows[0].offset_millis, Some(-500));
        assert!(all.rows[0].truncated);
        assert_eq!(all.rows[1].amount.as_deref(), Some("¥100"));
        assert_eq!(all.rows[2].kind, MessageKind::Membership);
        assert_eq!(all.rows[3].text, "挥手贴纸");
        assert_eq!(all.rows[4].offset_millis, None);

        let filter = Filter {
            query: " ärtist ".into(),
            start_millis: Some(-500),
            end_millis: Some(0),
        };
        assert_eq!(page(&source, &filter, None).unwrap().rows.len(), 1);
        let out = root.path().join("回放.csv");
        assert_eq!(export(&source, &out, &filter).unwrap(), 1);
        let csv = fs::read_to_string(&out).unwrap();
        assert!(csv.starts_with('\u{feff}'));
        let mut reader = csv::Reader::from_reader(csv.trim_start_matches('\u{feff}').as_bytes());
        let rows = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(&rows[0][0], "-500");
        assert_eq!(&rows[0][1], "'-00:00:00.500");
        assert_eq!(&rows[0][2], "'=ÄRTIST");
        assert_eq!(&rows[0][5], format!("'{long}👏"));
        assert!(export(&source, &out, &filter)
            .unwrap_err()
            .contains("同名文件"));
        assert_eq!(fs::read_to_string(&out).unwrap(), csv);
        assert_eq!(fs::read_to_string(&source).unwrap(), original);

        let broken_output = root.path().join("损坏.csv");
        fs::write(&source, format!("{original}{{not-json")).unwrap();
        assert!(export(&source, &broken_output, &filter)
            .unwrap_err()
            .contains("无效的 JSON"));
        assert!(!broken_output.exists());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
        fs::OpenOptions::new()
            .write(true)
            .open(&source)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert!(page(&source, &filter, None)
            .err()
            .unwrap()
            .contains("512 MiB"));
    }
}
