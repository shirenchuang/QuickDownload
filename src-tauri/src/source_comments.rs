use crate::{history_export::csv_row, model::MAX_SAFE_JSON_INTEGER};
use serde::{
    de::{DeserializeSeed, Error as DeError, IgnoredAny, MapAccess, SeqAccess, Visitor},
    Deserialize, Deserializer, Serialize,
};
use serde_json::Value;
use std::{
    fmt, fs,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
};

const MAX_SOURCE_BYTES: u64 = 128 * 1024 * 1024;
const PAGE_SIZE: usize = 30;
const PREVIEW_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum CommentKind {
    #[default]
    All,
    Top,
    Reply,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Filter {
    query: String,
    kind: CommentKind,
}

impl Filter {
    fn normalized(&self) -> Result<String, String> {
        let query = self.query.trim();
        if query.chars().count() > 120 || query.chars().any(char::is_control) {
            return Err("评论搜索最多支持 120 个字符的单行关键词。".into());
        }
        Ok(query.to_lowercase())
    }

    fn matches(&self, comment: &Comment, query: &str) -> bool {
        let kind_matches = match self.kind {
            CommentKind::All => true,
            CommentKind::Top => comment.parent_id.is_none(),
            CommentKind::Reply => comment.parent_id.is_some(),
        };
        kind_matches
            && (query.is_empty()
                || comment
                    .author
                    .as_deref()
                    .is_some_and(|author| author.to_lowercase().contains(query))
                || comment.text.to_lowercase().contains(query))
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct SavedComment {
    id: Value,
    parent: Value,
    author: Value,
    text: Value,
    html: Value,
    timestamp: Value,
    like_count: Value,
    is_pinned: Value,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    id: Option<String>,
    parent_id: Option<String>,
    author: Option<String>,
    text: String,
    published_at: Option<String>,
    likes: Option<u64>,
    pinned: Option<bool>,
    truncated: bool,
}

fn nonblank(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

fn identifier(value: &Value) -> Option<String> {
    nonblank(value).map(str::to_owned).or_else(|| {
        value
            .as_i64()
            .map(|id| id.to_string())
            .or_else(|| value.as_u64().map(|id| id.to_string()))
    })
}

impl SavedComment {
    fn projection(self) -> Option<Comment> {
        let text = nonblank(&self.text)
            .or_else(|| nonblank(&self.html))?
            .to_owned();
        Some(Comment {
            id: identifier(&self.id),
            parent_id: identifier(&self.parent).filter(|id| id != "root"),
            author: nonblank(&self.author).map(str::to_owned),
            text,
            published_at: self
                .timestamp
                .as_i64()
                .and_then(|timestamp| chrono::DateTime::from_timestamp(timestamp, 0))
                .filter(|date| (0..=9999).contains(&chrono::Datelike::year(date)))
                .map(|date| date.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            likes: self
                .like_count
                .as_u64()
                .filter(|&count| count <= MAX_SAFE_JSON_INTEGER),
            pinned: self.is_pinned.as_bool(),
            truncated: false,
        })
    }
}

struct CommentsDocument<F>(F);

impl<'de, F: FnMut(Comment) -> io::Result<()>> Visitor<'de> for CommentsDocument<F> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a yt-dlp metadata object")
    }

    fn visit_map<M: MapAccess<'de>>(mut self, mut map: M) -> Result<(), M::Error> {
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == "comments" {
                if found {
                    return Err(M::Error::duplicate_field("comments"));
                }
                found = true;
                map.next_value_seed(CommentList(&mut self.0))?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        Ok(())
    }
}

struct CommentList<'a, F>(&'a mut F);

impl<'de, F: FnMut(Comment) -> io::Result<()>> DeserializeSeed<'de> for CommentList<'_, F> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de, F: FnMut(Comment) -> io::Result<()>> Visitor<'de> for CommentList<'_, F> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a comment array or null")
    }

    fn visit_unit<E: DeError>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut entries: S) -> Result<(), S::Error> {
        while let Some(entry) = entries.next_element::<Option<SavedComment>>()? {
            if let Some(comment) = entry.and_then(SavedComment::projection) {
                (self.0)(comment).map_err(S::Error::custom)?;
            }
        }
        Ok(())
    }
}

fn scan(path: &Path, mut consume: impl FnMut(Comment) -> io::Result<()>) -> Result<(), String> {
    let read_error = "无法读取已保存评论，请刷新成品清单。";
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| read_error)?;
    let metadata = file.metadata().map_err(|_| read_error)?;
    if !metadata.is_file() {
        return Err(read_error.into());
    }
    crate::portable_file::check_size(metadata.len(), "评论来源文件", MAX_SOURCE_BYTES)?;
    let mut input = BufReader::new(file.take(MAX_SOURCE_BYTES + 1));
    if input
        .fill_buf()
        .map_err(|_| read_error)?
        .starts_with(b"\xef\xbb\xbf")
    {
        input.consume(3);
    }
    let mut writer_error = None;
    let mut parser = serde_json::Deserializer::from_reader(&mut input);
    let result = parser
        .deserialize_map(CommentsDocument(|comment| {
            consume(comment).inspect_err(|error| writer_error = Some(error.to_string()))
        }))
        .and_then(|()| parser.end());
    if let Some(error) = writer_error {
        return Err(format!("无法写入评论 CSV。{error}"));
    }
    if input.into_inner().limit() == 0 {
        return Err("评论来源文件需小于或等于 128 MiB。".into());
    }
    result.map_err(|error| {
        if error.is_io() {
            read_error.into()
        } else {
            "无法读取已保存评论。来源 JSON 的评论格式无效。".into()
        }
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Page {
    page: usize,
    page_size: usize,
    total: usize,
    matched: usize,
    rows: Vec<Comment>,
}

fn bound_preview(value: &mut String) -> bool {
    let truncated = value.len() > PREVIEW_BYTES;
    value.truncate(value.floor_char_boundary(PREVIEW_BYTES));
    truncated
}

pub(crate) fn page(path: &Path, filter: &Filter, page: usize) -> Result<Page, String> {
    let query = filter.normalized()?;
    let page = page.max(1);
    let offset = (page - 1).saturating_mul(PAGE_SIZE);
    let mut result = Page {
        page,
        page_size: PAGE_SIZE,
        total: 0,
        matched: 0,
        rows: Vec::new(),
    };
    scan(path, |mut comment| {
        result.total += 1;
        if filter.matches(&comment, &query) {
            if result.matched >= offset && result.rows.len() < PAGE_SIZE {
                comment.truncated = bound_preview(&mut comment.text);
                for field in [&mut comment.author, &mut comment.id, &mut comment.parent_id]
                    .into_iter()
                    .flatten()
                {
                    bound_preview(field);
                }
                result.rows.push(comment);
            }
            result.matched += 1;
        }
        Ok(())
    })?;
    Ok(result)
}

pub(crate) fn export(source: &Path, destination: &Path, filter: &Filter) -> Result<usize, String> {
    let query = filter.normalized()?;
    if !destination.is_absolute()
        || !destination
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("csv"))
    {
        return Err("请选择使用 .csv 扩展名的本地文件。".into());
    }
    let directory = destination.parent().ok_or("无法确定评论导出文件夹。")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)
        .map_err(|error| format!("无法创建评论 CSV。{error}"))?;
    let mut output = BufWriter::new(file.as_file_mut());
    let write_error = |error| format!("无法写入评论 CSV。{error}");
    output
        .write_all(b"\xef\xbb\xbf")
        .and_then(|()| {
            csv_row(
                &mut output,
                &[
                    "评论 ID",
                    "回复的评论 ID",
                    "作者",
                    "发布时间（UTC）",
                    "点赞",
                    "置顶",
                    "正文",
                ],
            )
        })
        .map_err(write_error)?;
    let mut count = 0;
    scan(source, |comment| {
        if filter.matches(&comment, &query) {
            let likes = comment.likes.map(|value| value.to_string());
            csv_row(
                &mut output,
                &[
                    comment.id.as_deref().unwrap_or(""),
                    comment.parent_id.as_deref().unwrap_or(""),
                    comment.author.as_deref().unwrap_or(""),
                    comment.published_at.as_deref().unwrap_or(""),
                    likes.as_deref().unwrap_or(""),
                    comment
                        .pinned
                        .map_or("", |value| if value { "是" } else { "否" }),
                    &comment.text,
                ],
            )?;
            count += 1;
        }
        Ok(())
    })?;
    if count == 0 {
        return Err("没有符合条件的已保存评论。".into());
    }
    output.flush().map_err(write_error)?;
    drop(output);
    file.as_file().sync_all().map_err(write_error)?;
    file.persist_noclobber(destination).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            "同名文件已存在，请使用新的文件名。".into()
        } else {
            format!("无法保存评论 CSV。{}", error.error)
        }
    })?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pages_and_exports_the_same_filtered_comments_without_shortening_the_csv() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("课程.info.json");
        let text = format!("=公式,\"原文\"\n{}字尾", "a".repeat(PREVIEW_BYTES));
        let mut comments = vec![
            json!({
                "id": 7687104957715156287_u64, "parent": "root", "author": "=ÄRTIST",
                "text": text, "like_count": 0, "timestamp": 1716192000,
                "is_pinned": true, "author_url": "https://example.test/private?token=not-exported"
            }),
            json!({
                "id": "reply", "parent": 7687104957715156287_u64, "author": "读者",
                "text": "回复 ÄRTIST", "timestamp": "unknown"
            }),
        ];
        comments.extend((0..36).map(|index| json!({"id": index, "text": format!("讨论 {index}")})));
        comments.extend([
            Value::Null,
            json!({"id": "without-text", "text": " "}),
            json!({"id": "html", "html": "<strong>正文</strong>"}),
        ]);
        let source_text = format!(
            "\u{feff}{}",
            json!({"title": "课程", "comment_count": 900, "comments": comments})
        );
        fs::write(&source, &source_text).unwrap();

        let all = Filter::default();
        let first = page(&source, &all, 1).unwrap();
        assert_eq!((first.total, first.matched, first.rows.len()), (39, 39, 30));
        assert_eq!(first.rows[0].text.len(), PREVIEW_BYTES);
        assert!(first.rows[0].truncated);
        assert_eq!(first.rows[0].likes, Some(0));
        assert_eq!(first.rows[0].pinned, Some(true));
        let second = page(&source, &all, 2).unwrap();
        assert_eq!(second.rows[0].id.as_deref(), Some("28"));
        assert_eq!(second.rows.last().unwrap().text, "<strong>正文</strong>");

        let replies = Filter {
            query: " ärtist ".into(),
            kind: CommentKind::Reply,
        };
        let reply = page(&source, &replies, 1).unwrap();
        assert_eq!((reply.total, reply.matched), (39, 1));
        assert_eq!(
            reply.rows[0].parent_id.as_deref(),
            Some("7687104957715156287")
        );
        assert!(reply.rows[0].published_at.is_none());

        let filtered = Filter {
            query: "ärtist".into(),
            kind: CommentKind::All,
        };
        let destination = directory.path().join("评论.csv");
        assert_eq!(page(&source, &filtered, 1).unwrap().matched, 2);
        assert_eq!(export(&source, &destination, &filtered).unwrap(), 2);
        let csv = fs::read_to_string(&destination).unwrap();
        assert!(csv.starts_with('\u{feff}'));
        assert!(!csv.contains("not-exported"));
        let mut reader = csv::Reader::from_reader(csv.trim_start_matches('\u{feff}').as_bytes());
        let records = reader.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(&records[0][0], "7687104957715156287");
        assert_eq!(&records[0][2], "'=ÄRTIST");
        assert_eq!(&records[0][3], "2024-05-20T08:00:00Z");
        assert_eq!(&records[0][4], "0");
        assert_eq!(&records[0][6], format!("'{text}"));
        assert_eq!(&records[1][1], "7687104957715156287");
        assert!(export(&source, &destination, &all)
            .unwrap_err()
            .contains("同名文件"));
        assert_eq!(fs::read_to_string(destination).unwrap(), csv);
        assert_eq!(fs::read_to_string(source).unwrap(), source_text);
    }

    #[test]
    fn handles_empty_and_large_metadata_and_never_publishes_a_partial_csv() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("archive.info.json");
        let destination = directory.path().join("archive.csv");
        let filter = Filter::default();
        for json in ["{}", r#"{"comments":null}"#, r#"{"comments":[]}"#] {
            fs::write(&source, json).unwrap();
            assert_eq!(page(&source, &filter, 1).unwrap().total, 0);
            assert!(export(&source, &destination, &filter)
                .unwrap_err()
                .contains("没有符合条件"));
            assert!(!destination.exists());
        }
        for invalid in [
            r#"{"comments":[{"text":"有效"}]} trailing"#,
            r#"{"comments":{"text":"not an array"}}"#,
            r#"{"comments":[{"text":"有效"}],"comments":[]}"#,
        ] {
            fs::write(&source, invalid).unwrap();
            assert!(page(&source, &filter, 1).is_err());
            assert!(export(&source, &destination, &filter).is_err());
            assert!(!destination.exists());
        }
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);

        let mut file = fs::File::create(&source).unwrap();
        file.write_all(br#"{"ignored":""#).unwrap();
        let buffer = [b'a'; 64 * 1024];
        for _ in 0..17 * 16 {
            file.write_all(&buffer).unwrap();
        }
        file.write_all(br#"","comments":[{"text":"ok"}]}"#).unwrap();
        assert_eq!(page(&source, &filter, 1).unwrap().total, 1);
        file.set_len(MAX_SOURCE_BYTES + 1).unwrap();
        assert!(page(&source, &filter, 1).err().unwrap().contains("128 MiB"));
    }
}
