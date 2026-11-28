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
    path::{Path, PathBuf},
    sync::LazyLock,
};

mod shortcut;
mod workbook;
pub(crate) use workbook::{WorkbookImports, WorkbookPreview, WorkbookRequest};
pub(crate) mod source_info;

const MAX_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 4 * MAX_BYTES;
pub const EXTENSIONS: &[&str] = &[
    "txt", "csv", "m3u", "m3u8", "url", "webloc", "desktop", "xlsx",
];
pub const LINK_EXTENSIONS: &[&str] = &["txt", "csv", "m3u", "m3u8", "url", "webloc", "desktop"];
const UNRECOGNIZED_FILE: &str =
    "请选择链接清单或来源快捷方式（TXT、CSV、M3U、M3U8、URL、WEBLOC、DESKTOP）。";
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

pub(crate) fn open_files(
    paths: &[PathBuf],
    workbooks: &WorkbookImports,
) -> Result<LinkFile, String> {
    match paths {
        [path] if extension(path) == "xlsx" => workbooks.open(path).map(LinkFile::Workbook),
        _ if paths.iter().any(|path| extension(path) == "xlsx") => {
            Err("请单独选择一个 Excel 文件，以便核对工作表和行范围。".into())
        }
        _ => read_imports(paths).map(LinkFile::Links),
    }
}

#[derive(Default)]
struct Collector {
    seen: HashSet<String>,
    links: Links,
}

impl Collector {
    fn extend(&mut self, mut links: Links) {
        self.links.invalid += links.invalid;
        self.links.ignored += links.ignored;
        self.links.duplicates += links.duplicates;
        for url in links.urls {
            if let Some(title) = links.titles.remove(&url) {
                self.links.titles.entry(url.clone()).or_insert(title);
            }
            self.add(url);
        }
    }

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
        _ => return Err(UNRECOGNIZED_FILE.into()),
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

fn read_link_bytes(path: &Path, extension: &str) -> Result<Vec<u8>, String> {
    if !LINK_EXTENSIONS.contains(&extension) {
        return Err(UNRECOGNIZED_FILE.into());
    }
    read_file_bytes(path, MAX_BYTES, "链接文件")
}

fn parse_link_bytes(path: &Path, extension: &str, bytes: &[u8]) -> Result<Links, String> {
    if shortcut::supports(extension) {
        let url = shortcut::read(extension, bytes)
            .and_then(|url| remote_url(&url))
            .ok_or("来源快捷方式中没有可导入的 HTTP 或 HTTPS 链接。")?;
        let mut links = Links::default();
        if let Some(title) = path
            .file_stem()
            .and_then(|name| link_title(&name.to_string_lossy()))
        {
            links.titles.insert(url.clone(), title);
        }
        links.urls.push(url);
        return Ok(links);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "请将链接文件保存为 UTF-8 编码")?;
    parse(extension, text)
}

pub(crate) fn read_imports(paths: &[PathBuf]) -> Result<BatchImport, String> {
    let count = paths.len();
    if count == 0 || count > INPUT_LIMIT {
        return Err(format!("一次可导入 1 到 {INPUT_LIMIT} 个链接文件。"));
    }
    let mut used_bytes = 0;
    let mut collector = Collector::default();
    let mut first_error = None;
    for path in paths {
        let extension = extension(path);
        let result = match read_link_bytes(path, &extension) {
            Ok(bytes) => {
                used_bytes += bytes.len() as u64;
                crate::portable_file::check_size(
                    used_bytes,
                    "选中的链接文件合计",
                    MAX_TOTAL_BYTES,
                )?;
                parse_link_bytes(path, &extension, &bytes)
            }
            Err(error) => Err(error),
        };
        match result {
            Ok(links) => collector.extend(links),
            Err(error) => {
                first_error.get_or_insert(error);
                collector.links.invalid += 1;
            }
        }
    }
    if collector.links.urls.is_empty() {
        if let Some(error) = first_error {
            return Err(error);
        }
    }
    Ok(BatchImport {
        file_name: match paths {
            [path] => file_name(path),
            _ => format!("{count} 个链接文件"),
        },
        limit: INPUT_LIMIT,
        links: collector.links,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, process::Command};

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
        assert!(read_imports(std::slice::from_ref(&file))
            .err()
            .unwrap()
            .contains("1 MiB"));

        fs::write(&file, b"\xff\xff").unwrap();
        assert!(read_imports(std::slice::from_ref(&file))
            .err()
            .unwrap()
            .contains("UTF-8"));

        let text = (0..=INPUT_LIMIT)
            .map(|id| format!("https://example.com/{id}\n"))
            .collect::<String>();
        fs::write(&file, text).unwrap();
        let result = read_imports(std::slice::from_ref(&file)).unwrap();
        assert_eq!(result.file_name, "链接.TXT");
        assert_eq!(result.limit, INPUT_LIMIT);
        assert_eq!(result.links.urls.len(), INPUT_LIMIT + 1);
    }

    #[test]
    fn multiple_link_files_keep_order_and_skip_failed_files() {
        let folder = tempfile::tempdir().unwrap();
        let mac = folder.path().join("苹果合集.webloc");
        let windows = folder.path().join("Windows.URL");
        let list = folder.path().join("来源.csv");
        let linux = folder.path().join("启动器.desktop");
        let missing = folder.path().join("missing.url");
        let source = "https://example.com/watch?a=1&b=2";
        let mut plist = plist::Dictionary::new();
        plist.insert("URL".into(), plist::Value::String(source.into()));
        plist.insert(
            "Metadata".into(),
            plist::Value::Array(vec![plist::Value::Dictionary(plist::Dictionary::new())]),
        );
        plist::Value::Dictionary(plist)
            .to_file_binary(&mac)
            .unwrap();
        let windows_text = format!("[InternetShortcut]\r\nURL={source}\r\n");
        let mut encoded = vec![0xff, 0xfe];
        encoded.extend(windows_text.encode_utf16().flat_map(u16::to_le_bytes));
        fs::write(&windows, encoded).unwrap();
        fs::write(
            &list,
            "标题,来源链接\n另一个作品,https://example.com/other\n",
        )
        .unwrap();
        fs::write(
            &linux,
            "[Desktop Entry]\nType=Application\nURL=https://example.com/unrelated\n",
        )
        .unwrap();
        let files = [mac, windows, list, linux, missing];
        let LinkFile::Links(file) = open_files(&files, &WorkbookImports::default()).unwrap() else {
            panic!("expected link files")
        };
        assert_eq!(file.file_name, "5 个链接文件");
        assert_eq!(file.links.urls, [source, "https://example.com/other"]);
        assert_eq!(file.links.titles[source], "苹果合集");
        assert_eq!(file.links.duplicates, 1);
        assert_eq!(file.links.invalid, 2);
    }

    #[test]
    fn shortcut_reads_only_declared_web_links() {
        let folder = tempfile::tempdir().unwrap();
        for (name, content) in [
            ("unrelated.url", "[Other]\nURL=https://example.com/other"),
            ("conflicting.url", "[InternetShortcut]\nURL=https://example.com/one\nURL=https://example.com/two"),
            ("local.url", "[InternetShortcut]\nURL=file:///tmp/sample.mp4"),
            ("credentials.url", "[InternetShortcut]\nURL=https://person:credential@example.com/watch"),
            ("missing.desktop", "[Desktop Entry]\nType=Link\n[Other]\nURL=https://example.com/other"),
            ("nested.webloc", "<plist><dict><key>Metadata</key><dict><key>URL</key><string>https://example.com/other</string></dict></dict></plist>"),
        ] {
            let file = folder.path().join(name);
            fs::write(&file, content).unwrap();
            assert!(read_imports(&[file]).is_err(), "{name}");
        }
    }

    #[test]
    fn workbook_selection_is_kept_separate_from_other_files() {
        let files = [PathBuf::from("table.XLSX"), PathBuf::from("source.url")];
        let error = open_files(&files, &WorkbookImports::default())
            .err()
            .unwrap();
        assert!(error.contains("单独选择一个 Excel"));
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
            let result = read_imports(std::slice::from_ref(&file)).unwrap();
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

    #[test]
    #[ignore = "requires bundled yt-dlp and a running tests/media_fixture.py"]
    fn imports_real_yt_dlp_shortcuts_and_resolves_the_source() {
        tauri::async_runtime::block_on(async {
            let folder = tempfile::tempdir().unwrap();
            let base =
                env::var("QD_TEST_BASE_URL").unwrap_or_else(|_| "http://127.0.0.1:44581".into());
            let resources = env::var_os("QD_TEST_RESOURCES")
                .map_or_else(|| folder.path().to_path_buf(), PathBuf::from);
            let tools = crate::engine::Tools::discover(&resources, folder.path().join("cache"));
            let source = format!("{base}/fixture.mp4?a=1&b=2");
            let output = Command::new(tools.yt_dlp_path().unwrap())
                .args([
                    "--ignore-config",
                    "--no-plugin-dirs",
                    "--skip-download",
                    "--write-url-link",
                    "--write-webloc-link",
                    "--write-desktop-link",
                    "--output",
                ])
                .arg(folder.path().join("影片来源.%(ext)s"))
                .args(["--", &source])
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let files = ["url", "webloc", "desktop"]
                .map(|ext| folder.path().join(format!("影片来源.{ext}")));
            let result = read_imports(&files).unwrap();
            assert_eq!(result.links.urls, [source.clone()]);
            assert_eq!(result.links.duplicates, 2);
            assert_eq!(result.links.invalid, 0);
            let inbox =
                crate::external_links::Inbox::open(&folder.path().join("inbox.db")).unwrap();
            inbox.import(&files).unwrap();
            let entries = inbox.links().unwrap();
            assert_eq!(entries.len(), 1);
            let entry = serde_json::to_value(&entries[0]).unwrap();
            assert_eq!(entry["url"].as_str(), Some(source.as_str()));
            assert_eq!(entry["title"].as_str(), Some("影片来源"));
            let analysis = tools
                .analyze_links(result.links.urls, None, &Default::default(), None)
                .await
                .unwrap();
            assert_eq!(
                analysis.result.items.len(),
                1,
                "{:?}",
                analysis.result.warnings
            );
        });
    }
}
