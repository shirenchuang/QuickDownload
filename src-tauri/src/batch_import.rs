use crate::{
    engine::{format_label, INPUT_LIMIT},
    model::web_url,
};
use regex::Regex;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs::OpenOptions,
    io::Read,
    path::Path,
    sync::LazyLock,
};

mod workbook;
pub(crate) use workbook::{WorkbookImports, WorkbookPreview, WorkbookRequest};
pub(crate) mod source_info;

const MAX_BYTES: u64 = 1024 * 1024;
pub const EXTENSIONS: &[&str] = &["txt", "csv", "m3u", "m3u8", "xlsx"];
pub const TEXT_EXTENSIONS: &[&str] = &["txt", "csv", "m3u", "m3u8"];
const TEXT_TITLE_HEADING: &str = "作品标题（文本）";
static SHARED_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)https?://[^\s<>"'，。！？；、）】》]+"#).expect("share link pattern")
});

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Links {
    pub urls: Vec<String>,
    #[serde(skip)]
    pub titles: HashMap<String, String>,
    pub duplicates: usize,
    pub invalid: usize,
    pub ignored: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchImport {
    pub(crate) file_name: String,
    limit: usize,
    #[serde(flatten)]
    pub(crate) links: Links,
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum LinkFile {
    Links(BatchImport),
    Workbook(WorkbookPreview),
}

pub(crate) fn open_file(path: &Path, workbooks: &WorkbookImports) -> Result<LinkFile, String> {
    if extension(path) == "xlsx" {
        workbooks.open(path).map(LinkFile::Workbook)
    } else {
        read_import(path).map(LinkFile::Links)
    }
}

#[derive(Default)]
struct Collector {
    seen: HashSet<String>,
    links: Links,
}

impl Collector {
    fn add(&mut self, url: String) {
        if self.seen.insert(url.clone()) {
            self.links.urls.push(url);
        } else {
            self.links.duplicates += 1;
        }
    }

    fn add_field(&mut self, field: &str) {
        self.add_titled_field(field, None);
    }

    fn add_titled_field(&mut self, field: &str, title: Option<String>) {
        let field = field.trim();
        if let Some(url) = remote_url(field) {
            if let Some(title) = title {
                self.links.titles.entry(url.clone()).or_insert(title);
            }
            self.add(url);
        } else if field.is_empty() || ignored_text(field) {
            self.links.ignored += 1;
        } else {
            self.links.invalid += 1;
        }
    }
}

fn http_prefix(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

fn remote_url(text: &str) -> Option<String> {
    if !http_prefix(text) || text.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return None;
    }
    web_url(text).map(|url| url.to_string())
}

fn ignored_text(text: &str) -> bool {
    if http_prefix(text) {
        return false;
    }
    let numeric = text
        .chars()
        .all(|ch| ch.is_ascii_digit() || ch.is_whitespace() || matches!(ch, '.' | ')' | '、'));
    let drive = text
        .as_bytes()
        .get(1..3)
        .is_some_and(|value| value == b":\\" || value == b":/");
    numeric
        || drive
        || text.starts_with(['#', '/', '\\'])
        || text.starts_with("./")
        || text.starts_with("../")
        || text.contains("://")
        || Path::new(text)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                [
                    "mp4", "mkv", "webm", "mov", "mp3", "m4a", "wav", "flac", "m3u", "m3u8",
                ]
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
            })
}

fn parse_text(text: &str, collector: &mut Collector) {
    for line in text
        .split(['\r', '\n'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some(url) = remote_url(
            line.trim_end_matches(['。', '！', '？', '；', '，', '、', '）', '】', '》']),
        ) {
            collector.add(url);
            continue;
        }
        let mut matches = SHARED_URL.find_iter(line).peekable();
        if matches.peek().is_some() {
            for found in matches {
                collector.add_field(
                    found
                        .as_str()
                        .trim_end_matches(['.', ',', '!', '?', ';', ')', ']', '}']),
                );
            }
        } else {
            collector.add_field(line);
        }
    }
}

fn normalized_heading(heading: &str) -> String {
    heading
        .chars()
        .filter(|ch| !ch.is_whitespace() && !matches!(ch, '_' | '-'))
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn is_link_heading(heading: &str) -> bool {
    matches!(
        normalized_heading(heading).as_str(),
        "url" | "link" | "sourceurl" | "webpageurl" | "来源链接" | "链接" | "网址" | "视频链接"
    )
}

pub(crate) fn link_title(value: &str) -> Option<String> {
    format_label(value, 240)
}

fn parse_csv(text: &str, collector: &mut Collector) -> Result<(), String> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader.headers().map_err(|_| "无法读取 CSV 表头")?;
    let column = headers
        .iter()
        .position(is_link_heading)
        .ok_or("CSV 需要一列名为 url、link、sourceURL 或 来源链接")?;
    let title_column = headers.iter().enumerate().find_map(|(index, heading)| {
        let name = normalized_heading(heading);
        matches!(
            name.as_str(),
            TEXT_TITLE_HEADING | "标题" | "作品标题" | "视频标题" | "title" | "videotitle"
        )
        .then_some((index, name == TEXT_TITLE_HEADING))
    });
    for record in reader.records() {
        if let Ok(record) = record {
            if let Some(field) = record.get(column) {
                let title = title_column.and_then(|(index, escaped)| {
                    let value = record.get(index)?;
                    let value = if escaped {
                        value.strip_prefix('\'').unwrap_or(value)
                    } else {
                        value
                    };
                    link_title(value)
                });
                collector.add_titled_field(field, title);
                continue;
            }
        }
        collector.links.invalid += 1;
    }
    Ok(())
}

fn parse_playlist(text: &str, collector: &mut Collector) -> Result<(), String> {
    let lines = || {
        text.split(['\r', '\n'])
            .map(str::trim)
            .filter(|line| !line.is_empty())
    };
    if lines().any(|line| line.starts_with("#EXT-X-")) {
        return Err("这是 HLS 流清单。请粘贴清单的网络链接来下载完整媒体。".into());
    }
    for line in lines() {
        if http_prefix(line) {
            collector.add_field(line);
        } else {
            // M3U also permits comments, metadata, and local or offline media entries.
            collector.links.ignored += 1;
        }
    }
    Ok(())
}

fn parse(extension: &str, text: &str) -> Result<Links, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut collector = Collector::default();
    match extension {
        "txt" => parse_text(text, &mut collector),
        "csv" => parse_csv(text, &mut collector)?,
        "m3u" | "m3u8" => parse_playlist(text, &mut collector)?,
        _ => return Err("请选择 TXT、CSV、XLSX、M3U 或 M3U8 文件".into()),
    }
    Ok(collector.links)
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn read_file_bytes(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    if !metadata.is_file() {
        return Err(format!("请选择普通{label}"));
    }
    crate::portable_file::check_size(metadata.len(), label, max_bytes)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    crate::portable_file::check_size(bytes.len() as u64, label, max_bytes)?;
    Ok(bytes)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

pub fn read_import(path: &Path) -> Result<BatchImport, String> {
    let extension = extension(path);
    if !TEXT_EXTENSIONS.contains(&extension.as_str()) {
        return Err("请选择 TXT、CSV、XLSX、M3U 或 M3U8 文件".into());
    }
    let bytes = read_file_bytes(path, MAX_BYTES, "链接文件")?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "请将链接文件保存为 UTF-8 编码")?;
    let links = parse(&extension, text)?;
    Ok(BatchImport {
        file_name: file_name(path),
        limit: INPUT_LIMIT,
        links,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, path::PathBuf};

    #[test]
    fn plain_text_keeps_shared_links_and_skips_numbering_and_paths() {
        let links = parse("txt", "\u{feff}  1 \t\r\n1. 分享 https://EXAMPLE.com/a。\r\nhttps://example.com/a\n2) https://example.com/b?value=one,two\n# 备注\nC:\\Videos\\sample.mp4\nsong.mp3\n无效内容\nhttp://\nftp://example.com/a\n").unwrap();
        assert_eq!(
            links.urls,
            [
                "https://example.com/a",
                "https://example.com/b?value=one,two"
            ]
        );
        assert_eq!(links.duplicates, 1);
        assert_eq!(links.ignored, 5);
        assert_eq!(links.invalid, 2);
    }

    #[test]
    fn csv_preserves_commas_and_reads_own_history_headers() {
        let links = parse(
            "csv",
            concat!(
                "\u{feff}\"标题\",\"来源链接\"\r\n",
                "\"带引号 \"\"A\"\"\n第二行\",\"https://example.com/video?names=a,b\"\r\n",
                "重复,https://example.com/video?names=a%2Cb\r\n",
                "同一地址,\"https://EXAMPLE.com/video?names=a,b\"\r\n",
                "离线,../track.mp3\r\n",
                "带账号,https://alice:password@example.com/item\r\n",
                "缺少链接列\r\n",
            ),
        )
        .unwrap();
        assert_eq!(
            links.urls,
            [
                "https://example.com/video?names=a,b",
                "https://example.com/video?names=a%2Cb"
            ]
        );
        assert_eq!(links.duplicates, 1);
        assert_eq!(links.ignored, 1);
        assert_eq!(links.invalid, 2);
        for header in ["url", "link", "sourceURL", "source_url"] {
            assert_eq!(
                parse(
                    "csv",
                    &format!("name,{header}\nitem,https://example.com/a\n")
                )
                .unwrap()
                .urls
                .len(),
                1
            );
        }
        assert!(parse("csv", "title,unknown\nTitle,https://example.com/a").is_err());
    }

    #[test]
    fn playlist_only_imports_remote_entries_and_handles_hls_as_a_manifest() {
        let text = "#EXTM3U\r\n#EXTINF:-1,直播\r\nhttps://example.com/live.m3u8\r\nfile:///Users/example/song.mp3\r\nrelative/video.mp4\r\nhttp://\r\n";
        for extension in ["m3u", "m3u8"] {
            let links = parse(extension, text).unwrap();
            assert_eq!(links.urls, ["https://example.com/live.m3u8"]);
            assert_eq!(links.ignored, 4);
            assert_eq!(links.invalid, 1);
        }
        let manifest = "#EXTM3U\n#EXT-X-TARGETDURATION:6\nhttps://example.com/segment.ts";
        assert!(parse("m3u8", manifest).unwrap_err().contains("HLS"));
    }

    #[test]
    fn importer_checks_size_encoding_and_reports_every_link_over_limit() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("链接.TXT");
        fs::File::create(&file)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(read_import(&file).err().unwrap().contains("1 MiB"));

        fs::write(&file, b"\xff\xff").unwrap();
        assert!(read_import(&file).err().unwrap().contains("UTF-8"));

        let text = (0..=INPUT_LIMIT)
            .map(|id| format!("https://example.com/{id}\n"))
            .collect::<String>();
        fs::write(&file, text).unwrap();
        let result = read_import(&file).unwrap();
        assert_eq!(result.file_name, "链接.TXT");
        assert_eq!(result.limit, INPUT_LIMIT);
        assert_eq!(result.links.urls.len(), INPUT_LIMIT + 1);
    }

    #[test]
    #[ignore = "requires bundled yt-dlp and a running tests/media_fixture.py"]
    fn imported_urls_use_the_actual_analyzer() {
        tauri::async_runtime::block_on(async {
            let folder = tempfile::tempdir().unwrap();
            let base =
                env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
            let resources = env::var_os("QD_TEST_RESOURCES")
                .map_or_else(|| folder.path().to_path_buf(), PathBuf::from);
            let file = folder.path().join("素材.csv");
            fs::write(&file, format!("标题,来源链接\r\n\"片段,1\",\"{base}/fixture.mp4\"\r\n网页,{base}/page.html\r\n重复,{base}/fixture.mp4\r\n")).unwrap();
            let result = read_import(&file).unwrap();
            assert_eq!(result.links.duplicates, 1);
            let tools = crate::engine::Tools::discover(&resources, folder.path().join("cache"));
            let analysis = tools
                .analyze_links(result.links.urls, None, &Default::default(), None)
                .await
                .unwrap();
            assert_eq!(
                analysis.result.items.len(),
                2,
                "{:?}",
                analysis.result.warnings
            );
        });
    }
}
